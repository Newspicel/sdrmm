use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::net::UdpSocket;
use tokio::sync::mpsc::{self, UnboundedReceiver};
use tokio::sync::watch;

use crate::Error;
use crate::crypto::Crypt;
use crate::handshake::process_init1;
use crate::types::Logger;

use super::generation_window::GenerationWindow;
use super::packet::{
    Packet, PacketFlags, PacketType, build_c2s_header, is_unencrypted, packet_flags, packet_type,
};
use super::quicklz::Qlz;
use super::traffic::{
    PacketLoss, PacketLossEstimator, RoundTrip, RoundTripEstimator, TrafficMeter, TrafficSnapshot,
};

const MAX_OUT_PACKET_SIZE: usize = 500;
const RECEIVE_PACKET_WINDOW_SIZE: u32 = 1024;
const UNACKED_RECEIVE_WINDOW_SIZE: u32 = 1 << 15;
const PING_INTERVAL_MS: u64 = 5000;
const PACKET_TIMEOUT_MS: u64 = 60000;
const MAX_RETRY_INTERVAL_MS: u64 = 1000;
const HEADER_SIZE: usize = 5;
const TAG_SIZE: usize = 8;
const VOICE_HEADER_SIZE: usize = 3;
const RESEND_BASE_INTERVAL_MS: u64 = 500;
const RESEND_LOOP_INTERVAL_MS: u64 = 100;
const MAX_PENDING_PINGS: usize = 16;

pub type OnPacket = Box<dyn FnMut(Packet) + Send>;
pub type OnClose = Box<dyn FnMut(Option<Error>) + Send>;

struct ResendPacket {
    packet: Packet,
    first_send: Instant,
    last_send: Instant,
    retry_count: u32,
    next_interval: u64,
    dummy: bool,
}

struct HandlerCore {
    crypt: Crypt,
    client_id: u16,
    closed: bool,
    last_message_received: Instant,
    packet_counter: [u16; 9],
    generation_counter: [u32; 9],
    recv_window_command: GenerationWindow,
    recv_window_command_low: GenerationWindow,
    recv_window_voice: GenerationWindow,
    recv_window_voice_whisper: GenerationWindow,
    send_window_command: GenerationWindow,
    send_window_command_low: GenerationWindow,
    command_queue: HashMap<u16, Packet>,
    command_low_queue: HashMap<u16, Packet>,
    ack_manager: HashMap<i64, ResendPacket>,
    init_packet_check: Option<ResendPacket>,
    next_command_id: u16,
    next_command_low_id: u16,
    pending_sends: Vec<Vec<u8>>,
    started_at: Instant,
    traffic: TrafficMeter,
    round_trip: RoundTripEstimator,
    packet_loss: PacketLossEstimator,
    /// When each keepalive ping still waiting for its pong was sent, by packet id.
    pings_sent: VecDeque<(u16, Instant)>,
    logger: Arc<dyn Logger>,
}

impl HandlerCore {
    fn build_and_track_packet(
        &mut self,
        p_type: PacketType,
        data: Vec<u8>,
        flags: u8,
        dummy: bool,
    ) -> Vec<u8> {
        let flags = apply_protocol_flags(p_type, flags);

        let p_id = self.packet_counter[p_type as usize];
        let p_gen = self.generation_counter[p_type as usize];

        if p_type != PacketType::Init1 {
            self.packet_counter[p_type as usize] = p_id.wrapping_add(1);
            if self.packet_counter[p_type as usize] == 0 {
                self.generation_counter[p_type as usize] =
                    self.generation_counter[p_type as usize].wrapping_add(1);
            }
        }

        let p = Packet {
            type_flagged: (p_type as u8) | flags,
            id: p_id,
            client_id: self.client_id,
            generation_id: p_gen,
            data,
            received_at: Instant::now(),
        };

        if p_type == PacketType::Command {
            self.send_window_command.advance_to_excluded(p.id as u32);
        } else if p_type == PacketType::CommandLow {
            self.send_window_command_low
                .advance_to_excluded(p.id as u32);
        }

        let unencrypted = (flags & PacketFlags::Unencrypted) != 0;
        let header = build_c2s_header(&p);
        let (ciphertext, tag) = self
            .crypt
            .encrypt(
                p_type as u8,
                p.id,
                p.generation_id,
                &header,
                &p.data,
                dummy,
                unencrypted,
            )
            .expect("encrypt failed");

        let mut final_bytes = Vec::with_capacity(TAG_SIZE + HEADER_SIZE + ciphertext.len());
        final_bytes.extend_from_slice(&tag[..TAG_SIZE.min(tag.len())]);
        final_bytes.extend_from_slice(&header);
        final_bytes.extend_from_slice(&ciphertext);

        let rp = ResendPacket {
            packet: p,
            first_send: Instant::now(),
            last_send: Instant::now(),
            retry_count: 0,
            next_interval: RESEND_BASE_INTERVAL_MS,
            dummy: !self.crypt.crypto_init_complete,
        };

        if p_type == PacketType::Init1 {
            self.init_packet_check = Some(rp);
        } else if p_type == PacketType::Command || p_type == PacketType::CommandLow {
            let key = ((p_type as i64) << 16) | rp.packet.id as i64;
            self.ack_manager.insert(key, rp);
        }

        final_bytes
    }

    fn queue_send(&mut self, bytes: Vec<u8>) {
        self.pending_sends.push(bytes);
    }

    fn elapsed_ms(&self, at: Instant) -> u64 {
        at.saturating_duration_since(self.started_at).as_millis() as u64
    }

    fn record_sent_datagram(&mut self, data: &[u8]) {
        if data.len() > TAG_SIZE + HEADER_SIZE - 1 {
            if let Some(p_type) = PacketType::from_u8(data[TAG_SIZE + HEADER_SIZE - 1] & 0x0f) {
                let now_ms = self.elapsed_ms(Instant::now());
                self.traffic.record_sent(p_type, data.len(), now_ms);
            }
        }
    }

    fn traffic_snapshot(&mut self) -> TrafficSnapshot {
        let now_ms = self.elapsed_ms(Instant::now());
        self.traffic.snapshot(now_ms)
    }

    fn round_trip(&self) -> Option<RoundTrip> {
        self.round_trip.get()
    }

    fn packet_loss(&mut self) -> Option<PacketLoss> {
        let now_ms = self.elapsed_ms(Instant::now());
        self.packet_loss.snapshot(now_ms)
    }
}

/// 出站分包计划：`(offset, len, 是否带 Fragmented 标志)`。
///
/// 语音不分片（实时媒体，单帧必然装得下）。其余类型一律切到
/// `MAX_OUT_PACKET_SIZE` 以内：超长数据报服务端会直接丢弃，被丢的命令包
/// 拿不到 ack，60 秒后就会把整条连接按 ack 超时掐掉。
fn plan_fragments(
    p_type: PacketType,
    data_len: usize,
    max_chunk: usize,
) -> Vec<(usize, usize, bool)> {
    let fragmentable = p_type != PacketType::Voice && p_type != PacketType::VoiceWhisper;
    if !fragmentable || data_len <= max_chunk {
        return vec![(0, data_len, false)];
    }

    let mut plan = Vec::with_capacity(data_len / max_chunk + 1);
    let mut pos = 0;
    let mut first = true;
    while pos < data_len {
        let end = (pos + max_chunk).min(data_len);
        let last = end == data_len;
        plan.push((pos, end - pos, first != last));
        pos = end;
        first = false;
    }
    plan
}

fn send_fragmented(
    core: &Arc<Mutex<HandlerCore>>,
    send_tx: &Arc<Mutex<Option<mpsc::UnboundedSender<Vec<u8>>>>>,
    p_type: PacketType,
    data: Vec<u8>,
    flags: u8,
) {
    let max_chunk = MAX_OUT_PACKET_SIZE - HEADER_SIZE - TAG_SIZE;
    let plan = plan_fragments(p_type, data.len(), max_chunk);

    let packets = {
        let mut core = core.lock().unwrap();
        let dummy = !core.crypt.crypto_init_complete;
        plan.into_iter()
            .map(|(offset, len, fragmented)| {
                let mut p_flags = flags;
                if fragmented {
                    p_flags |= PacketFlags::Fragmented;
                }
                let chunk = data[offset..offset + len].to_vec();
                core.build_and_track_packet(p_type, chunk, p_flags, dummy)
            })
            .collect::<Vec<Vec<u8>>>()
    };

    if let Some(tx) = send_tx.lock().unwrap().as_ref() {
        for bytes in packets {
            let _ = tx.send(bytes);
        }
    }
}

fn send_voice(
    core: &Arc<Mutex<HandlerCore>>,
    send_tx: &Arc<Mutex<Option<mpsc::UnboundedSender<Vec<u8>>>>>,
    data: Vec<u8>,
    codec: i32,
) {
    let Some(tx) = send_tx.lock().unwrap().clone() else {
        return;
    };

    let final_bytes = {
        let mut core = core.lock().unwrap();
        if core.closed {
            return;
        }

        let p_id = core.packet_counter[PacketType::Voice as usize];
        core.packet_counter[PacketType::Voice as usize] = p_id.wrapping_add(1);
        if core.packet_counter[PacketType::Voice as usize] == 0 {
            core.generation_counter[PacketType::Voice as usize] =
                core.generation_counter[PacketType::Voice as usize].wrapping_add(1);
        }

        let payload_len = VOICE_HEADER_SIZE + data.len();
        let mut voice_payload = vec![0u8; payload_len];
        voice_payload[..2].copy_from_slice(&p_id.to_be_bytes());
        voice_payload[2] = codec as u8;
        voice_payload[VOICE_HEADER_SIZE..].copy_from_slice(&data);

        let type_flagged = (PacketType::Voice as u8) | PacketFlags::Unencrypted;
        let header = build_c2s_header_raw(p_id, core.client_id, type_flagged);

        let mut final_bytes = Vec::with_capacity(TAG_SIZE + HEADER_SIZE + payload_len);
        final_bytes.extend_from_slice(&core.crypt.fake_signature);
        final_bytes.extend_from_slice(&header);
        final_bytes.extend_from_slice(&voice_payload);
        final_bytes
    };

    let _ = tx.send(final_bytes);
}

// ---- PacketSender (lightweight handle for bg tasks) --------------------------

/// A lightweight handle that can send packets, cloned for background tasks.
pub struct PacketSender {
    core: Arc<Mutex<HandlerCore>>,
    send_tx: Arc<Mutex<Option<mpsc::UnboundedSender<Vec<u8>>>>>,
    shutdown_tx: Arc<Mutex<Option<watch::Sender<bool>>>>,
}

impl PacketSender {
    pub fn set_crypt(&self, crypt: Crypt) {
        let mut core = self.core.lock().unwrap();
        core.crypt = crypt;
    }

    pub fn send_packet(&self, p_type: PacketType, data: Vec<u8>, flags: u8) {
        send_fragmented(&self.core, &self.send_tx, p_type, data, flags);
    }

    pub fn send_voice_packet(&self, data: Vec<u8>, codec: i32) {
        send_voice(&self.core, &self.send_tx, data, codec);
    }

    pub fn set_client_id(&self, id: i32) {
        let mut core = self.core.lock().unwrap();
        core.client_id = id as u16;
    }

    pub fn set_crypto_init_complete(&self) {
        let mut core = self.core.lock().unwrap();
        core.crypt.crypto_init_complete = true;
    }

    pub fn received_final_init_ack(&self) {
        let mut core = self.core.lock().unwrap();
        core.init_packet_check = None;
    }

    pub fn create_command_sender(&self) -> Arc<dyn Fn(Vec<u8>) + Send + Sync> {
        let core = Arc::clone(&self.core);
        let send_tx = Arc::clone(&self.send_tx);
        Arc::new(move |data: Vec<u8>| {
            send_fragmented(&core, &send_tx, PacketType::Command, data, 0);
        })
    }

    /// What this connection has carried so far, per direction and class.
    pub fn traffic_snapshot(&self) -> TrafficSnapshot {
        self.core.lock().unwrap().traffic_snapshot()
    }

    /// The keepalive round-trip time, or `None` before the first pong.
    pub fn round_trip(&self) -> Option<RoundTrip> {
        self.core.lock().unwrap().round_trip()
    }

    /// Server-to-client packet loss over the trailing 60-second window.
    pub fn packet_loss(&self) -> Option<PacketLoss> {
        self.core.lock().unwrap().packet_loss()
    }

    /// Close the handler — mirrors `PacketHandler::close()`.
    /// Sets closed flag, signals shutdown, and drops the send channel.
    pub fn close(&self) {
        let mut core = self.core.lock().unwrap();
        if core.closed {
            return;
        }
        core.closed = true;
        drop(core);

        if let Some(tx) = self.shutdown_tx.lock().unwrap().take() {
            let _ = tx.send(true);
        }
        self.send_tx.lock().unwrap().take();
    }
}

pub struct PacketHandler {
    on_packet: Mutex<Option<OnPacket>>,
    on_close: Mutex<Option<OnClose>>,
    core: Arc<Mutex<HandlerCore>>,
    send_tx: Arc<Mutex<Option<mpsc::UnboundedSender<Vec<u8>>>>>,
    shutdown_tx: Arc<Mutex<Option<watch::Sender<bool>>>>,
    bg_handle: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl PacketHandler {
    pub fn set_on_packet(&self, cb: OnPacket) {
        *self.on_packet.lock().unwrap() = Some(cb);
    }

    pub fn set_on_close(&self, cb: OnClose) {
        *self.on_close.lock().unwrap() = Some(cb);
    }

    pub fn new(crypt: Crypt, logger: Arc<dyn Logger>) -> Self {
        let mut packet_counter = [0u16; 9];
        packet_counter[PacketType::Command as usize] = 1;
        packet_counter[PacketType::Init1 as usize] = 101;

        Self {
            on_packet: Mutex::new(None),
            on_close: Mutex::new(None),
            core: Arc::new(Mutex::new(HandlerCore {
                crypt,
                client_id: 0,
                closed: false,
                last_message_received: Instant::now(),
                packet_counter,
                generation_counter: [0u32; 9],
                recv_window_command: GenerationWindow::new(1 << 16, RECEIVE_PACKET_WINDOW_SIZE),
                recv_window_command_low: GenerationWindow::new(1 << 16, RECEIVE_PACKET_WINDOW_SIZE),
                recv_window_voice: GenerationWindow::new(1 << 16, UNACKED_RECEIVE_WINDOW_SIZE),
                recv_window_voice_whisper: GenerationWindow::new(
                    1 << 16,
                    UNACKED_RECEIVE_WINDOW_SIZE,
                ),
                send_window_command: GenerationWindow::new(1 << 16, RECEIVE_PACKET_WINDOW_SIZE),
                send_window_command_low: GenerationWindow::new(1 << 16, RECEIVE_PACKET_WINDOW_SIZE),
                command_queue: HashMap::new(),
                command_low_queue: HashMap::new(),
                ack_manager: HashMap::new(),
                init_packet_check: None,
                next_command_id: 0,
                next_command_low_id: 0,
                pending_sends: Vec::new(),
                started_at: Instant::now(),
                traffic: TrafficMeter::new(),
                round_trip: RoundTripEstimator::new(),
                packet_loss: PacketLossEstimator::new(MAX_PENDING_PINGS),
                pings_sent: VecDeque::with_capacity(MAX_PENDING_PINGS),
                logger: logger.clone(),
            })),
            send_tx: Arc::new(Mutex::new(None)),
            shutdown_tx: Arc::new(Mutex::new(None)),
            bg_handle: Mutex::new(None),
        }
    }

    pub fn set_client_id(&self, id: i32) {
        let mut core = self.core.lock().unwrap();
        core.client_id = id as u16;
    }

    pub fn set_crypto_init_complete(&self) {
        let mut core = self.core.lock().unwrap();
        core.crypt.crypto_init_complete = true;
    }

    pub fn received_final_init_ack(&self) {
        let mut core = self.core.lock().unwrap();
        core.init_packet_check = None;
    }

    pub fn close(&self) {
        let mut core = self.core.lock().unwrap();
        if core.closed {
            return;
        }
        core.closed = true;
        drop(core);

        if let Some(tx) = self.shutdown_tx.lock().unwrap().take() {
            let _ = tx.send(true);
        }
        self.send_tx.lock().unwrap().take();
    }

    /// Take the background task handle (must call `close()` first).
    pub fn take_handle(&self) -> Option<tokio::task::JoinHandle<()>> {
        self.bg_handle.lock().unwrap().take()
    }

    pub async fn connect(&self, addr: &str) -> Result<(), crate::Error> {
        let (host, port) = parse_addr(addr);

        let socket = Arc::new(UdpSocket::bind("0.0.0.0:0").await?);
        socket.connect(format!("{}:{}", host, port)).await?;

        let (send_tx, send_rx) = mpsc::unbounded_channel();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let on_packet = Arc::new(Mutex::new(self.on_packet.lock().unwrap().take()));
        let on_close = Arc::new(Mutex::new(self.on_close.lock().unwrap().take()));

        let core = Arc::clone(&self.core);
        let bg_socket = Arc::clone(&socket);

        let handle = tokio::spawn(async move {
            bg_task(core, bg_socket, send_rx, shutdown_rx, on_packet, on_close).await;
        });

        *self.bg_handle.lock().unwrap() = Some(handle);
        *self.send_tx.lock().unwrap() = Some(send_tx);
        *self.shutdown_tx.lock().unwrap() = Some(shutdown_tx);

        Ok(())
    }

    pub fn send_packet(&self, p_type: PacketType, data: Vec<u8>, flags: u8) {
        send_fragmented(&self.core, &self.send_tx, p_type, data, flags);
    }

    pub fn send_voice_packet(&self, data: Vec<u8>, codec: i32) {
        send_voice(&self.core, &self.send_tx, data, codec);
    }

    pub fn create_command_sender(&self) -> Arc<dyn Fn(Vec<u8>) + Send + Sync> {
        let core = Arc::clone(&self.core);
        let send_tx = Arc::clone(&self.send_tx);
        Arc::new(move |data: Vec<u8>| {
            send_fragmented(&core, &send_tx, PacketType::Command, data, 0);
        })
    }

    /// What this connection has carried so far, per direction and class.
    pub fn traffic_snapshot(&self) -> TrafficSnapshot {
        self.core.lock().unwrap().traffic_snapshot()
    }

    /// The keepalive round-trip time, or `None` before the first pong.
    pub fn round_trip(&self) -> Option<RoundTrip> {
        self.core.lock().unwrap().round_trip()
    }

    /// Server-to-client packet loss over the trailing 60-second window.
    pub fn packet_loss(&self) -> Option<PacketLoss> {
        self.core.lock().unwrap().packet_loss()
    }

    /// Create a lightweight [`PacketSender`] handle for use in background tasks.
    pub fn create_packet_sender(&self) -> PacketSender {
        PacketSender {
            core: Arc::clone(&self.core),
            send_tx: Arc::clone(&self.send_tx),
            shutdown_tx: Arc::clone(&self.shutdown_tx),
        }
    }
}

impl Drop for PacketHandler {
    fn drop(&mut self) {
        self.close();
    }
}

// ---- Background task ---------------------------------------------------------

async fn send_datagram(
    core: &Arc<Mutex<HandlerCore>>,
    socket: &UdpSocket,
    bytes: &[u8],
) -> std::io::Result<usize> {
    core.lock().unwrap().record_sent_datagram(bytes);
    socket.send(bytes).await
}

async fn bg_task(
    core: Arc<Mutex<HandlerCore>>,
    socket: Arc<UdpSocket>,
    mut send_rx: UnboundedReceiver<Vec<u8>>,
    mut shutdown_rx: watch::Receiver<bool>,
    on_packet: Arc<Mutex<Option<OnPacket>>>,
    on_close: Arc<Mutex<Option<OnClose>>>,
) {
    let init1_result: Result<Option<Vec<u8>>, Error> = {
        let mut c = core.lock().unwrap();
        let result = process_init1(&mut c.crypt, None);
        match result {
            Ok(Some(init1_data)) => {
                let bytes = c.build_and_track_packet(PacketType::Init1, init1_data, 0, true);
                Ok(Some(bytes))
            }
            Ok(None) => Ok(None),
            Err(e) => Err(e),
        }
    };

    match init1_result {
        Ok(Some(bytes)) => {
            if send_datagram(&core, &socket, &bytes).await.is_err() {
                let mut c = core.lock().unwrap();
                trigger_close(
                    &mut *c,
                    &on_close,
                    Some(Error::from("failed to send init1")),
                );
                return;
            }
        }
        Ok(None) => {}
        Err(e) => {
            let mut c = core.lock().unwrap();
            trigger_close(&mut *c, &on_close, Some(e));
            return;
        }
    }

    let mut recv_buf = vec![0u8; 65535];
    let mut ping_interval = tokio::time::interval(Duration::from_millis(PING_INTERVAL_MS));
    let mut resend_interval = tokio::time::interval(Duration::from_millis(RESEND_LOOP_INTERVAL_MS));

    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => {
                break;
            }
            result = socket.recv(&mut recv_buf) => {
                let n = match result {
                    Ok(n) => n,
                    Err(e) => {
                        let mut c = core.lock().unwrap();
                        trigger_close(&mut *c, &on_close, Some(Error::from(format!("socket recv error: {e}"))));
                        break;
                    }
                };
                let received_at = Instant::now();

                let (pending, was_closed) = {
                    let mut c = core.lock().unwrap();
                    if c.closed {
                        break;
                    }
                    c.last_message_received = received_at;

                    handle_raw_packet(&mut c, &recv_buf[..n], received_at, &on_packet);

                    let p = std::mem::take(&mut c.pending_sends);
                    let wc = c.closed;
                    (p, wc)
                };
                for bytes in pending {
                    let _ = send_datagram(&core, &socket, &bytes).await;
                }
                if was_closed {
                    break;
                }
            }
            Some(bytes) = send_rx.recv() => {
                let _ = send_datagram(&core, &socket, &bytes).await;
            }
            _ = ping_interval.tick() => {
                let maybe_ping = {
                    let mut c = core.lock().unwrap();
                    if c.crypt.crypto_init_complete && !c.closed {
                        let id = c.packet_counter[PacketType::Ping as usize];
                        let sent_at = Instant::now();
                        c.pings_sent.retain(|&(existing_id, _)| existing_id != id);
                        c.pings_sent.push_back((id, sent_at));
                        if c.pings_sent.len() > MAX_PENDING_PINGS {
                            c.pings_sent.pop_front();
                        }
                        let sent_ms = c.elapsed_ms(sent_at);
                        c.packet_loss.record_ping_sent(id, sent_ms);
                        Some(c.build_and_track_packet(
                            PacketType::Ping, vec![], PacketFlags::Unencrypted, false,
                        ))
                    } else {
                        None
                    }
                };
                if let Some(bytes) = maybe_ping {
                    let _ = send_datagram(&core, &socket, &bytes).await;
                }
            }
            _ = resend_interval.tick() => {
                let pending: Vec<Vec<u8>> = {
                    let mut c = core.lock().unwrap();
                    if c.closed { break; }
                    let now = Instant::now();
                    check_resends_sync(&mut c, now, &on_close);
                    let now_ms = c.elapsed_ms(now);
                    c.packet_loss.flush(now_ms);
                    std::mem::take(&mut c.pending_sends)
                };
                for bytes in pending {
                    let _ = send_datagram(&core, &socket, &bytes).await;
                }
            }
        }
    }

    let mut cb = on_close.lock().unwrap();
    if let Some(ref mut f) = *cb {
        f(None);
    }
}

// ---- Packet processing -------------------------------------------------------

fn handle_raw_packet(
    c: &mut HandlerCore,
    raw: &[u8],
    received_at: Instant,
    on_packet: &Arc<Mutex<Option<OnPacket>>>,
) {
    if raw.len() < 11 {
        return;
    }

    let tag = &raw[..TAG_SIZE];
    let header = &raw[TAG_SIZE..TAG_SIZE + 3];
    let ciphertext = &raw[TAG_SIZE + 3..];

    let (parsed_id, parsed_type_flagged) = super::packet::parse_s2c_header(header);
    let p_type_val = parsed_type_flagged & 0x0f;
    let Some(p_type) = PacketType::from_u8(p_type_val) else {
        c.logger
            .debug("packet of unknown type dropped", &[&p_type_val]);
        return;
    };
    if p_type == PacketType::Init1 && c.crypt.crypto_init_complete {
        return;
    }

    let generation_id = resolve_generation(c, parsed_id, p_type_val);

    let mut p = Packet {
        type_flagged: parsed_type_flagged,
        id: parsed_id,
        client_id: 0,
        generation_id,
        data: Vec::new(),
        received_at,
    };

    let decrypted = decrypt_packet_data(c, &p, header, ciphertext, tag);
    let (plaintext, dummy_used) = match decrypted {
        Some(v) => v,
        None => return,
    };
    p.data = plaintext;

    advance_receive_generation(c, p_type, p.id);
    let now_ms = c.elapsed_ms(p.received_at);
    c.traffic.record_received(p_type, raw.len(), now_ms);
    c.packet_loss.record_received(p_type, p.id, now_ms);

    if p_type == PacketType::Pong && p.data.len() >= 2 {
        let acked = u16::from_be_bytes([p.data[0], p.data[1]]);
        let matched = if let Some(pos) = c.pings_sent.iter().position(|&(id, _)| id == acked) {
            if let Some((_, sent_at)) = c.pings_sent.remove(pos) {
                let rtt_ms = p
                    .received_at
                    .saturating_duration_since(sent_at)
                    .as_secs_f64()
                    * 1000.0;
                c.round_trip.add(rtt_ms);
            }
            true
        } else {
            false
        };
        c.packet_loss.record_pong_received(acked, matched, now_ms);
    }

    if p_type == PacketType::Ping {
        send_pong(c, p.id, dummy_used);
        return;
    }

    if !handle_command_window_and_ack(c, &p, dummy_used) {
        return;
    }

    handle_packet_queue(c, p.clone(), on_packet);
    update_post_receive_state(c, &p);
}

fn resolve_generation(c: &HandlerCore, id: u16, p_type: u8) -> u32 {
    match p_type {
        0 => c.recv_window_voice.get_generation(id as u32),
        1 => c.recv_window_voice_whisper.get_generation(id as u32),
        2 => c.recv_window_command.get_generation(id as u32),
        3 => c.recv_window_command_low.get_generation(id as u32),
        6 => c.send_window_command.get_generation(id as u32),
        7 => c.send_window_command_low.get_generation(id as u32),
        _ => 0,
    }
}

fn advance_receive_generation(c: &mut HandlerCore, p_type: PacketType, id: u16) {
    match p_type {
        PacketType::Voice => c.recv_window_voice.advance_after(id as u32),
        PacketType::VoiceWhisper => c.recv_window_voice_whisper.advance_after(id as u32),
        _ => {}
    }
}

fn decrypt_packet_data(
    c: &mut HandlerCore,
    p: &Packet,
    header: &[u8],
    ciphertext: &[u8],
    tag: &[u8],
) -> Option<(Vec<u8>, bool)> {
    let unencrypted = is_unencrypted(p);
    let dummy = !c.crypt.crypto_init_complete;
    let dummy_used = dummy;
    let p_type = packet_type(p)?;
    let p_type_val = p_type as u8;
    let generation = p.generation_id;

    let r = c.crypt.decrypt(
        p_type_val,
        p.id,
        generation,
        header,
        ciphertext,
        tag,
        dummy,
        unencrypted,
    );
    if let Ok(plaintext) = r {
        return Some((plaintext, dummy_used));
    }

    if dummy || unencrypted {
        return None;
    }

    if !matches!(p_type, PacketType::Voice | PacketType::VoiceWhisper) {
        for &offset in &[-1i32, 1i32] {
            let guess_gen = (generation as i32).wrapping_add(offset);
            if guess_gen < 0 {
                continue;
            }
            let guess_gen = guess_gen as u32;
            let r = c.crypt.decrypt(
                p_type_val, p.id, guess_gen, header, ciphertext, tag, false, false,
            );
            if let Ok(plaintext) = r {
                return Some((plaintext, false));
            }
        }
    }

    if matches!(
        p_type,
        PacketType::Command | PacketType::CommandLow | PacketType::Ack
    ) {
        let r = c.crypt.decrypt(
            p_type_val,
            p.id,
            generation,
            header,
            ciphertext,
            tag,
            true,
            unencrypted,
        );
        if let Ok(plaintext) = r {
            return Some((plaintext, true));
        }
    }

    None
}

fn handle_command_window_and_ack(c: &mut HandlerCore, p: &Packet, dummy_used: bool) -> bool {
    let Some(p_type) = packet_type(p) else {
        return false;
    };
    if p_type != PacketType::Command && p_type != PacketType::CommandLow {
        return true;
    }

    let (win, ack_type): (&mut GenerationWindow, PacketType) = if p_type == PacketType::Command {
        (&mut c.recv_window_command, PacketType::Ack)
    } else {
        (&mut c.recv_window_command_low, PacketType::AckLow)
    };

    if !win.is_in_window(p.id as u32) {
        if win.is_old_packet(p.id as u32) {
            send_ack(c, p.id, ack_type, dummy_used);
        }
        return false;
    }
    send_ack(c, p.id, ack_type, dummy_used);
    true
}

fn send_ack(c: &mut HandlerCore, packet_id: u16, ack_type: PacketType, dummy_used: bool) {
    let mut ack_data = vec![0u8; 2];
    ack_data[..2].copy_from_slice(&packet_id.to_be_bytes());
    let bytes = c.build_and_track_packet(ack_type, ack_data, 0, dummy_used);
    c.queue_send(bytes);
}

fn send_pong(c: &mut HandlerCore, p_id: u16, dummy_used: bool) {
    let mut pong_data = vec![0u8; 2];
    pong_data[..2].copy_from_slice(&p_id.to_be_bytes());
    let bytes = c.build_and_track_packet(
        PacketType::Pong,
        pong_data,
        PacketFlags::Unencrypted,
        dummy_used,
    );
    c.queue_send(bytes);
}

fn handle_packet_queue(c: &mut HandlerCore, p: Packet, on_packet: &Arc<Mutex<Option<OnPacket>>>) {
    let Some(p_type) = packet_type(&p) else {
        return;
    };
    if p_type != PacketType::Command && p_type != PacketType::CommandLow {
        let mut cb = on_packet.lock().unwrap();
        if let Some(ref mut f) = *cb {
            f(p);
        }
        return;
    }

    let is_command = p_type == PacketType::Command;
    let queue = if is_command {
        &mut c.command_queue
    } else {
        &mut c.command_low_queue
    };
    let win = if is_command {
        &mut c.recv_window_command
    } else {
        &mut c.recv_window_command_low
    };
    let next_id = if is_command {
        &mut c.next_command_id
    } else {
        &mut c.next_command_low_id
    };

    let p_id = p.id;
    queue.insert(p_id, p);

    fast_forward_missing_packets(queue, win, next_id);

    loop {
        let current = *next_id;

        let _packet = match queue.get(&current) {
            Some(p) => p,
            None => break,
        };

        let result = try_reassemble(queue, win, current);
        let (reassembled, new_next) = match result {
            Some(v) => v,
            None => break,
        };

        *next_id = new_next;

        let mut assembled = reassembled;
        try_decompress(&c.logger, &mut assembled);

        let mut cb = on_packet.lock().unwrap();
        if let Some(ref mut f) = *cb {
            f(assembled);
        }
    }
}

fn fast_forward_missing_packets(
    queue: &HashMap<u16, Packet>,
    win: &mut GenerationWindow,
    next_id: &mut u16,
) {
    while !queue.contains_key(next_id) && has_old_newer_packet(queue, *next_id) {
        *next_id = next_id.wrapping_add(1);
        win.advance(1);
    }
}

fn try_reassemble(
    queue: &mut HashMap<u16, Packet>,
    win: &mut GenerationWindow,
    next_id: u16,
) -> Option<(Packet, u16)> {
    // Standalone (non-fragmented) packet — matches JS #tryReassemble fast path.
    let is_standalone = queue
        .get(&next_id)
        .map(|p| packet_flags(p) & PacketFlags::Fragmented == 0)
        .unwrap_or(false);
    if is_standalone {
        let pkt = queue.remove(&next_id)?;
        win.advance(1);
        return Some((pkt, next_id.wrapping_add(1)));
    }

    // Fragmented sequence — collect fragment IDs until we find the terminator.
    let mut fragment_ids: Vec<u16> = Vec::new();
    let mut total_size = 0;
    let mut curr_id = next_id;
    let mut start_seen = false;

    loop {
        let frag = match queue.get(&curr_id) {
            Some(f) => f,
            None => return None,
        };
        fragment_ids.push(curr_id);
        total_size += frag.data.len();

        let fragmented = packet_flags(frag) & PacketFlags::Fragmented != 0;
        if !start_seen {
            start_seen = true;
            if !fragmented {
                break;
            }
        } else if fragmented {
            break;
        }
        curr_id = curr_id.wrapping_add(1);
    }

    let mut combined = Vec::with_capacity(total_size);

    let first_frag = queue.remove(&next_id)?;
    combined.extend_from_slice(&first_frag.data);
    win.advance(1);
    let mut new_next = next_id.wrapping_add(1);

    for &frag_id in &fragment_ids[1..] {
        if let Some(frag) = queue.remove(&frag_id) {
            combined.extend_from_slice(&frag.data);
            win.advance(1);
            new_next = frag_id.wrapping_add(1);
        }
    }

    let mut reassembled = first_frag;
    reassembled.data = combined;
    reassembled.type_flagged &= !PacketFlags::Fragmented;

    Some((reassembled, new_next))
}

fn try_decompress(logger: &Arc<dyn Logger>, packet: &mut Packet) {
    if packet_flags(packet) & PacketFlags::Compressed == 0 {
        return;
    }
    let mut qlz = Qlz::new();
    match qlz.decompress(&packet.data) {
        Ok(data) => {
            packet.data = data;
            packet.type_flagged &= !PacketFlags::Compressed;
        }
        Err(err) => {
            logger.debug("decompression failed", &[&packet.id, &format!("{err:?}")]);
        }
    }
}

fn update_post_receive_state(c: &mut HandlerCore, p: &Packet) {
    let Some(p_type) = packet_type(p) else {
        return;
    };

    if (p_type == PacketType::Ack || p_type == PacketType::AckLow) && p.data.len() >= 2 {
        let ack_id = u16::from_be_bytes([p.data[0], p.data[1]]);
        let target_type = if p_type == PacketType::Ack {
            PacketType::Command
        } else {
            PacketType::CommandLow
        };
        let key = ((target_type as i64) << 16) | ack_id as i64;
        c.ack_manager.remove(&key);
    }
}

// ---- Resend logic ------------------------------------------------------------

fn check_resends_sync(c: &mut HandlerCore, now: Instant, on_close: &Arc<Mutex<Option<OnClose>>>) {
    if now.duration_since(c.last_message_received).as_millis() as u64 > PACKET_TIMEOUT_MS {
        c.logger.warn("idle timeout", &[]);
        trigger_close(c, on_close, Some(Error::from("idle timeout")));
        return;
    }

    if let Some(ref mut rp) = c.init_packet_check {
        do_resend_sync(&mut c.crypt, rp, now, &mut c.pending_sends, &c.logger);
    }

    // Iterate in insertion order (matching JS Map iteration).
    // Remove each entry, check timeout, do resend, then reinsert.
    let keys: Vec<i64> = c.ack_manager.keys().cloned().collect();
    for key in keys {
        let mut rp = match c.ack_manager.remove(&key) {
            Some(rp) => rp,
            None => continue,
        };

        if now.duration_since(rp.first_send).as_millis() as u64 > PACKET_TIMEOUT_MS {
            trigger_close(c, on_close, Some(Error::from("packet ack timeout")));
            return;
        }

        do_resend_sync(&mut c.crypt, &mut rp, now, &mut c.pending_sends, &c.logger);
        c.ack_manager.insert(key, rp);
    }
}

fn do_resend_sync(
    crypt: &mut Crypt,
    rp: &mut ResendPacket,
    now: Instant,
    pending_sends: &mut Vec<Vec<u8>>,
    logger: &Arc<dyn Logger>,
) {
    if (now.duration_since(rp.last_send).as_millis() as u64) < rp.next_interval {
        return;
    }

    rp.last_send = now;
    rp.retry_count += 1;
    rp.next_interval = (rp.next_interval * 2).min(MAX_RETRY_INTERVAL_MS);

    let dummy = rp.dummy;
    let unencrypted = (packet_flags(&rp.packet) & PacketFlags::Unencrypted) != 0;
    let header = build_c2s_header(&rp.packet);
    let Some(p_type) = packet_type(&rp.packet) else {
        return;
    };

    logger.debug(
        "resending packet",
        &[&(p_type as u8), &rp.packet.id, &rp.retry_count],
    );

    let (ciphertext, tag) = crypt
        .encrypt(
            p_type as u8,
            rp.packet.id,
            rp.packet.generation_id,
            &header,
            &rp.packet.data,
            dummy,
            unencrypted,
        )
        .expect("resend encrypt failed");

    let mut final_bytes = Vec::with_capacity(TAG_SIZE + HEADER_SIZE + ciphertext.len());
    final_bytes.extend_from_slice(&tag[..TAG_SIZE.min(tag.len())]);
    final_bytes.extend_from_slice(&header);
    final_bytes.extend_from_slice(&ciphertext);

    pending_sends.push(final_bytes);
}

fn trigger_close(c: &mut HandlerCore, on_close: &Arc<Mutex<Option<OnClose>>>, err: Option<Error>) {
    if c.closed {
        return;
    }
    c.closed = true;
    let mut cb = on_close.lock().unwrap();
    if let Some(ref mut f) = *cb {
        f(err);
    }
}

// ---- Helper functions --------------------------------------------------------

fn apply_protocol_flags(p_type: PacketType, flags: u8) -> u8 {
    if p_type == PacketType::Command || p_type == PacketType::CommandLow {
        flags | PacketFlags::NewProtocol
    } else {
        flags
    }
}

fn has_old_newer_packet(queue: &HashMap<u16, Packet>, next_id: u16) -> bool {
    let now = Instant::now();
    for (id, pkg) in queue {
        let id_val = *id;
        let diff = id_val.wrapping_sub(next_id) as u64;
        if diff < 0x8000 && now.duration_since(pkg.received_at).as_millis() > 5000 {
            return true;
        }
    }
    false
}

fn parse_addr(addr: &str) -> (String, u16) {
    if let Some(pos) = addr.rfind(':') {
        if pos > 0 {
            let host = addr[..pos].to_string();
            let port: u16 = addr[pos + 1..].parse().unwrap_or(9987);
            return (host, port);
        }
    }
    (addr.to_string(), 9987)
}

fn build_c2s_header_raw(id: u16, client_id: u16, type_flagged: u8) -> Vec<u8> {
    let mut header = vec![0u8; 5];
    header[..2].copy_from_slice(&id.to_be_bytes());
    header[2..4].copy_from_slice(&client_id.to_be_bytes());
    header[4] = type_flagged;
    header
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAX_CHUNK: usize = MAX_OUT_PACKET_SIZE - HEADER_SIZE - TAG_SIZE;

    #[test]
    fn oversized_command_is_split_within_the_packet_limit() {
        let plan = plan_fragments(PacketType::Command, 2000, MAX_CHUNK);
        assert!(plan.len() > 1);
        assert!(plan.iter().all(|(_, len, _)| *len <= MAX_CHUNK));
        assert_eq!(plan.iter().map(|(_, len, _)| len).sum::<usize>(), 2000);
        assert_eq!(plan[0].0, 0);
        assert!(plan.iter().all(|(offset, len, _)| offset + len <= 2000));
    }

    #[test]
    fn only_the_first_and_last_fragment_carry_the_fragmented_flag() {
        let plan = plan_fragments(PacketType::Command, 2000, MAX_CHUNK);
        let flags: Vec<bool> = plan.iter().map(|(_, _, fragmented)| *fragmented).collect();
        assert_eq!(flags, vec![true, false, false, false, true]);
    }

    #[test]
    fn payload_within_one_packet_is_not_fragmented() {
        assert_eq!(
            plan_fragments(PacketType::Command, MAX_CHUNK, MAX_CHUNK),
            vec![(0, MAX_CHUNK, false)]
        );
    }

    #[test]
    fn voice_is_never_fragmented() {
        assert_eq!(
            plan_fragments(PacketType::Voice, MAX_CHUNK * 4, MAX_CHUNK),
            vec![(0, MAX_CHUNK * 4, false)]
        );
    }

    #[test]
    fn handler_records_received_traffic_and_pong_rtt() {
        let crypt = Crypt::new(crate::crypto::generate_identity(0));
        let handler = PacketHandler::new(crypt, Arc::new(crate::types::NoopLogger));
        let on_packet: Arc<Mutex<Option<OnPacket>>> = Arc::new(Mutex::new(None));

        let sent_at = Instant::now() - Duration::from_millis(25);
        {
            let mut core = handler.core.lock().unwrap();
            core.pings_sent.push_back((7, sent_at));

            // Unencrypted S2C Pong packet acknowledging ping id 7.
            let mut raw = vec![0u8; TAG_SIZE + 3 + 2];
            raw[..TAG_SIZE].copy_from_slice(&core.crypt.fake_signature);
            raw[TAG_SIZE..TAG_SIZE + 2].copy_from_slice(&0u16.to_be_bytes());
            raw[TAG_SIZE + 2] = (PacketType::Pong as u8) | PacketFlags::Unencrypted;
            raw[TAG_SIZE + 3..TAG_SIZE + 5].copy_from_slice(&7u16.to_be_bytes());

            handle_raw_packet(&mut core, &raw, Instant::now(), &on_packet);
        }

        let snap = handler.traffic_snapshot();
        assert_eq!(snap.received.keepalive.packets, 1);
        assert_eq!(snap.received.keepalive.bytes, (TAG_SIZE + 3 + 2) as u64);

        let rt = handler.round_trip().expect("rtt recorded");
        assert!(rt.mean_ms >= 25.0);
        assert_eq!(rt.deviation_ms, 0.0);
    }

    #[test]
    fn packets_of_undefined_types_are_dropped() {
        let crypt = Crypt::new(crate::crypto::generate_identity(0));
        let handler = PacketHandler::new(crypt, Arc::new(crate::types::NoopLogger));
        let delivered = Arc::new(Mutex::new(Vec::<u8>::new()));
        let delivered_cb = Arc::clone(&delivered);
        let on_packet: Arc<Mutex<Option<OnPacket>>> =
            Arc::new(Mutex::new(Some(Box::new(move |p| {
                delivered_cb.lock().unwrap().push(p.type_flagged & 0x0f);
            }))));

        let mut core = handler.core.lock().unwrap();
        for nibble in 0..=15u8 {
            let mut raw = vec![0u8; TAG_SIZE + 3 + 5];
            raw[..TAG_SIZE].copy_from_slice(&core.crypt.fake_signature);
            raw[TAG_SIZE + 2] = nibble | PacketFlags::Unencrypted;
            handle_raw_packet(&mut core, &raw, Instant::now(), &on_packet);
        }
        drop(core);
        assert!(delivered.lock().unwrap().iter().all(|nibble| *nibble <= 8));
        assert!(delivered.lock().unwrap().contains(&0));
    }

    #[test]
    fn handler_records_sent_datagrams_by_class() {
        let crypt = Crypt::new(crate::crypto::generate_identity(0));
        let handler = PacketHandler::new(crypt, Arc::new(crate::types::NoopLogger));

        {
            let mut core = handler.core.lock().unwrap();
            let cmd = core.build_and_track_packet(PacketType::Command, b"ping".to_vec(), 0, true);
            core.record_sent_datagram(&cmd);

            let ping = core.build_and_track_packet(
                PacketType::Ping,
                vec![],
                PacketFlags::Unencrypted,
                false,
            );
            core.record_sent_datagram(&ping);
        }

        let snap = handler.traffic_snapshot();
        assert_eq!(snap.sent.control.packets, 1);
        assert!(snap.sent.control.bytes > 0);
        assert_eq!(snap.sent.keepalive.packets, 1);
        assert_eq!(snap.sent.keepalive.bytes, (TAG_SIZE + HEADER_SIZE) as u64);
    }

    #[test]
    fn handler_isolates_sequences_and_tracks_control_retransmits() {
        let crypt = Crypt::new(crate::crypto::generate_identity(0));
        let handler = PacketHandler::new(crypt, Arc::new(crate::types::NoopLogger));
        let on_packet: Arc<Mutex<Option<OnPacket>>> = Arc::new(Mutex::new(None));

        let send_unencrypted =
            |core: &mut HandlerCore, p_type: PacketType, id: u16, data: &[u8]| {
                let mut raw = vec![0u8; TAG_SIZE + 3 + data.len()];
                raw[..TAG_SIZE].copy_from_slice(&core.crypt.fake_signature);
                raw[TAG_SIZE..TAG_SIZE + 2].copy_from_slice(&id.to_be_bytes());
                raw[TAG_SIZE + 2] = (p_type as u8) | PacketFlags::Unencrypted;
                raw[TAG_SIZE + 3..].copy_from_slice(data);
                handle_raw_packet(core, &raw, Instant::now(), &on_packet);
            };

        {
            let mut core = handler.core.lock().unwrap();
            core.started_at = Instant::now() - Duration::from_secs(5);
            // Interleave Voice & VoiceWhisper with completely unrelated ids (no loss).
            send_unencrypted(&mut core, PacketType::Voice, 10, b"v0");
            send_unencrypted(&mut core, PacketType::VoiceWhisper, 200, b"w0");
            send_unencrypted(&mut core, PacketType::Voice, 11, b"v1");
            send_unencrypted(&mut core, PacketType::VoiceWhisper, 201, b"w1");

            // Command gap (id=1 missed) + CommandLow unrelated id=90.
            send_unencrypted(&mut core, PacketType::Command, 0, b"c0");
            send_unencrypted(&mut core, PacketType::CommandLow, 90, b"l0");
            send_unencrypted(&mut core, PacketType::Command, 2, b"c2");

            // Advance elapsed clock by forcing started_at back 100ms, then deliver RTO retransmit of Command id=1.
            core.started_at -= Duration::from_millis(100);
            send_unencrypted(&mut core, PacketType::Command, 1, b"c1");
            // Duplicate of Command id=1 must not double-count.
            core.started_at -= Duration::from_millis(100);
            send_unencrypted(&mut core, PacketType::Command, 1, b"c1");
        }

        let loss = handler.packet_loss().expect("packet loss tracked");
        assert_eq!(loss.speech, 0.0);
        // Control: Command(0,1,2) + CommandLow(90) = 4 expected, 1 lost.
        assert!((loss.control - 0.25).abs() < 1e-9);
        assert!((loss.total - 0.125).abs() < 1e-9);
    }

    #[test]
    fn send_voice_packet_wraps_u16_without_overflow_and_increments_generation() {
        let crypt = Crypt::new(crate::crypto::generate_identity(0));
        let handler = PacketHandler::new(crypt, Arc::new(crate::types::NoopLogger));
        let (tx, mut rx) = mpsc::unbounded_channel();
        *handler.send_tx.lock().unwrap() = Some(tx);

        {
            let mut core = handler.core.lock().unwrap();
            core.client_id = 0x1234;
            core.packet_counter[PacketType::Voice as usize] = 65534;
        }

        for expected_id in [65534u16, 65535u16, 0u16] {
            handler.send_voice_packet(vec![0xaa, 0xbb], 5);
            let datagram = rx.try_recv().expect("voice datagram queued");
            let header_id = u16::from_be_bytes([datagram[TAG_SIZE], datagram[TAG_SIZE + 1]]);
            let payload_id = u16::from_be_bytes([
                datagram[TAG_SIZE + HEADER_SIZE],
                datagram[TAG_SIZE + HEADER_SIZE + 1],
            ]);
            assert_eq!(header_id, expected_id);
            assert_eq!(payload_id, expected_id);
            assert_eq!(datagram[TAG_SIZE + HEADER_SIZE + 2], 5);
        }

        let core = handler.core.lock().unwrap();
        assert_eq!(core.packet_counter[PacketType::Voice as usize], 1);
        assert_eq!(core.generation_counter[PacketType::Voice as usize], 1);
    }

    #[test]
    fn send_voice_packet_without_send_tx_does_not_consume_counter() {
        let crypt = Crypt::new(crate::crypto::generate_identity(0));
        let handler = PacketHandler::new(crypt, Arc::new(crate::types::NoopLogger));

        handler.send_voice_packet(vec![1, 2, 3], 4);

        let core = handler.core.lock().unwrap();
        assert_eq!(core.packet_counter[PacketType::Voice as usize], 0);
        assert_eq!(core.generation_counter[PacketType::Voice as usize], 0);
    }

    fn build_encrypted_s2c_packet(
        crypt: &mut Crypt,
        p_type: PacketType,
        id: u16,
        generation: u32,
        payload: &[u8],
    ) -> Vec<u8> {
        let mut header = [0u8; 3];
        header[..2].copy_from_slice(&id.to_be_bytes());
        header[2] = p_type as u8;
        let (key, nonce) = crypt.get_key_nonce(true, id, generation, p_type as u8, false);
        let eax = crate::crypto::EAX::new(&key).expect("eax");
        let (ciphertext, tag) = eax.encrypt(&nonce, &header, payload);

        let mut raw = Vec::with_capacity(TAG_SIZE + 3 + ciphertext.len());
        raw.extend_from_slice(&tag[..TAG_SIZE]);
        raw.extend_from_slice(&header);
        raw.extend_from_slice(&ciphertext);
        raw
    }

    fn crypt_with_session_secret() -> Crypt {
        let mut crypt = Crypt::new(crate::crypto::generate_identity(0));
        crypt
            .set_shared_secret(&[1u8; 10], &[2u8; 10], &[3u8; 20])
            .unwrap();
        crypt
    }

    #[test]
    fn encrypted_voice_and_whisper_decrypt_across_u16_wrap() {
        let mut server_crypt = crypt_with_session_secret();
        let handler = PacketHandler::new(server_crypt.clone(), Arc::new(crate::types::NoopLogger));
        let delivered = Arc::new(Mutex::new(Vec::<(u8, u16, u32, Vec<u8>)>::new()));
        let delivered_cb = Arc::clone(&delivered);
        let on_packet: Arc<Mutex<Option<OnPacket>>> =
            Arc::new(Mutex::new(Some(Box::new(move |p| {
                delivered_cb.lock().unwrap().push((
                    p.type_flagged & 0x0f,
                    p.id,
                    p.generation_id,
                    p.data,
                ));
            }))));

        let payload = [0u8, 1, 0, 2, 4, 0xaa];
        let frames = [
            (PacketType::Voice, 65535, 0),
            (PacketType::Voice, 0, 1),
            (PacketType::Voice, 32768, 1),
            (PacketType::Voice, 65535, 1),
            (PacketType::Voice, 0, 2),
            (PacketType::VoiceWhisper, 7, 0),
            (PacketType::VoiceWhisper, 65535, 0),
            (PacketType::VoiceWhisper, 0, 1),
        ];

        {
            let mut core = handler.core.lock().unwrap();
            for (p_type, id, generation) in frames {
                let raw =
                    build_encrypted_s2c_packet(&mut server_crypt, p_type, id, generation, &payload);
                handle_raw_packet(&mut core, &raw, Instant::now(), &on_packet);
            }
        }

        let got: Vec<(u8, u16, u32)> = delivered
            .lock()
            .unwrap()
            .iter()
            .map(|(t, id, generation, _)| (*t, *id, *generation))
            .collect();
        assert_eq!(
            got,
            vec![
                (0, 65535, 0),
                (0, 0, 1),
                (0, 32768, 1),
                (0, 65535, 1),
                (0, 0, 2),
                (1, 7, 0),
                (1, 65535, 0),
                (1, 0, 1),
            ]
        );
    }

    #[test]
    fn encrypted_voice_handles_loss_late_packets_and_rejects_wrong_generation() {
        let mut server_crypt = crypt_with_session_secret();
        let handler = PacketHandler::new(server_crypt.clone(), Arc::new(crate::types::NoopLogger));
        let delivered = Arc::new(Mutex::new(Vec::<(u16, u32)>::new()));
        let delivered_cb = Arc::clone(&delivered);
        let on_packet: Arc<Mutex<Option<OnPacket>>> =
            Arc::new(Mutex::new(Some(Box::new(move |p| {
                delivered_cb.lock().unwrap().push((p.id, p.generation_id));
            }))));

        let payload = [0u8, 1, 0, 2, 4, 0xaa];
        let mut deliver = |core: &mut HandlerCore, id: u16, generation: u32| {
            let raw = build_encrypted_s2c_packet(
                &mut server_crypt,
                PacketType::Voice,
                id,
                generation,
                &payload,
            );
            handle_raw_packet(core, &raw, Instant::now(), &on_packet);
        };

        {
            let mut core = handler.core.lock().unwrap();
            deliver(&mut core, 64000, 0);
            deliver(&mut core, 464, 1);
            // Wrong-generation packet at id=465 with gen=0 must be rejected.
            deliver(&mut core, 465, 0);
            // Late packet from gen 0 before the wrap still decrypts without corrupting gen 1.
            deliver(&mut core, 65530, 0);
            deliver(&mut core, 465, 1);
        }

        assert_eq!(
            *delivered.lock().unwrap(),
            vec![(64000, 0), (464, 1), (65530, 0), (465, 1)]
        );
    }

    #[test]
    fn handle_raw_packet_preserves_received_at_on_packet() {
        let crypt = Crypt::new(crate::crypto::generate_identity(0));
        let handler = PacketHandler::new(crypt, Arc::new(crate::types::NoopLogger));
        let received = Arc::new(Mutex::new(Vec::new()));
        let received_cb = Arc::clone(&received);
        let on_packet: Arc<Mutex<Option<OnPacket>>> =
            Arc::new(Mutex::new(Some(Box::new(move |p| {
                received_cb.lock().unwrap().push(p.received_at);
            }))));

        let expected_at = Instant::now() - Duration::from_millis(42);
        {
            let mut core = handler.core.lock().unwrap();
            let mut raw = vec![0u8; TAG_SIZE + 3 + 5];
            raw[..TAG_SIZE].copy_from_slice(&core.crypt.fake_signature);
            raw[TAG_SIZE..TAG_SIZE + 2].copy_from_slice(&1u16.to_be_bytes());
            raw[TAG_SIZE + 2] = (PacketType::Voice as u8) | PacketFlags::Unencrypted;
            raw[TAG_SIZE + 3..].copy_from_slice(&[0, 1, 0, 2, 4]);
            handle_raw_packet(&mut core, &raw, expected_at, &on_packet);
        }

        assert_eq!(*received.lock().unwrap(), vec![expected_at]);
    }

    #[test]
    fn init1_resend_survives_incoming_init1_until_final_ack_and_drops_after_init() {
        let crypt = Crypt::new(crate::crypto::generate_identity(0));
        let handler = PacketHandler::new(crypt, Arc::new(crate::types::NoopLogger));
        let delivered = Arc::new(Mutex::new(Vec::<u8>::new()));
        let delivered_cb = Arc::clone(&delivered);
        let on_packet: Arc<Mutex<Option<OnPacket>>> =
            Arc::new(Mutex::new(Some(Box::new(move |p| {
                delivered_cb.lock().unwrap().push(p.type_flagged & 0x0f);
            }))));
        let on_close: Arc<Mutex<Option<OnClose>>> = Arc::new(Mutex::new(None));

        let mut raw_init1 = Vec::with_capacity(TAG_SIZE + 3 + 21);
        raw_init1.extend_from_slice(b"TS3INIT1");
        raw_init1.extend_from_slice(&101u16.to_be_bytes());
        raw_init1.push(PacketType::Init1 as u8);
        raw_init1.extend_from_slice(&[0x55u8; 21]);

        {
            let mut core = handler.core.lock().unwrap();
            let first = core.build_and_track_packet(PacketType::Init1, vec![0xaa, 0xbb], 0, true);
            assert!(core.init_packet_check.is_some());

            // Incoming Init1 does not clear init_packet_check.
            handle_raw_packet(&mut core, &raw_init1, Instant::now(), &on_packet);
            assert!(core.init_packet_check.is_some());
            assert_eq!(*delivered.lock().unwrap(), vec![PacketType::Init1 as u8]);

            let future = Instant::now() + Duration::from_millis(RESEND_BASE_INTERVAL_MS + 50);
            check_resends_sync(&mut core, future, &on_close);
            assert_eq!(core.pending_sends, vec![first]);
            core.pending_sends.clear();
        }

        // Only received_final_init_ack clears init_packet_check and stops resends.
        handler.received_final_init_ack();
        {
            let mut core = handler.core.lock().unwrap();
            assert!(core.init_packet_check.is_none());
            let future = Instant::now() + Duration::from_millis(RESEND_BASE_INTERVAL_MS * 4);
            check_resends_sync(&mut core, future, &on_close);
            assert!(core.pending_sends.is_empty());

            // After crypto_init_complete == true, incoming Init1 is dropped before on_packet.
            core.crypt
                .set_shared_secret(&[1u8; 10], &[2u8; 10], &[3u8; 20])
                .unwrap();
            handle_raw_packet(&mut core, &raw_init1, Instant::now(), &on_packet);
            assert_eq!(delivered.lock().unwrap().len(), 1);
        }
    }

    #[test]
    fn clientek_resends_with_dummy_key_even_after_crypto_init_completes() {
        let crypt = Crypt::new(crate::crypto::generate_identity(0));
        let handler = PacketHandler::new(crypt, Arc::new(crate::types::NoopLogger));
        let on_close: Arc<Mutex<Option<OnClose>>> = Arc::new(Mutex::new(None));
        let payload = b"clientek ek=x proof=y";

        let first_datagram = {
            let mut core = handler.core.lock().unwrap();
            let flags = apply_protocol_flags(PacketType::Command, 0);
            core.build_and_track_packet(PacketType::Command, payload.to_vec(), flags, true)
        };

        // crypto_init2 completes right after clientek is sent.
        {
            let mut core = handler.core.lock().unwrap();
            core.crypt
                .set_shared_secret(&[4u8; 10], &[5u8; 20], &[6u8; 30])
                .unwrap();
            let future = Instant::now() + Duration::from_millis(RESEND_BASE_INTERVAL_MS + 50);
            check_resends_sync(&mut core, future, &on_close);
            assert_eq!(core.pending_sends.len(), 1);
            let resent = core.pending_sends.pop().unwrap();
            assert_eq!(resent, first_datagram);

            // Decrypt the resent C2S datagram using the dummy key (from_server=false).
            let tag = &resent[..TAG_SIZE];
            let header = &resent[TAG_SIZE..TAG_SIZE + HEADER_SIZE];
            let ciphertext = &resent[TAG_SIZE + HEADER_SIZE..];
            let p_id = u16::from_be_bytes([header[0], header[1]]);
            let p_type = header[4] & 0x0f;

            let (dummy_key, dummy_nonce) = core.crypt.get_key_nonce(false, p_id, 0, p_type, true);
            let decrypted = crate::crypto::EAX::new(&dummy_key)
                .unwrap()
                .decrypt(&dummy_nonce, header, ciphertext, tag)
                .expect("resent clientek must decrypt with dummy key");
            assert_eq!(decrypted, payload);

            // Session key must fail to decrypt the resent clientek.
            let (sess_key, sess_nonce) = core.crypt.get_key_nonce(false, p_id, 0, p_type, false);
            assert!(
                crate::crypto::EAX::new(&sess_key)
                    .unwrap()
                    .decrypt(&sess_nonce, header, ciphertext, tag)
                    .is_err()
            );
        }
    }
}
