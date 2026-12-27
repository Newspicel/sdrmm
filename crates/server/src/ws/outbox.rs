use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::extract::ws::Message;
use sdrmm_wire::{FrameError, FrameKind};
use tokio::sync::Notify;

const BYTE_LIMIT: usize = 16 * 1024 * 1024;
const FRAME_LIMIT: usize = 8 * 1024 * 1024;
const AUDIO_AGE: Duration = Duration::from_millis(100);
const MEDIA_AGE: Duration = Duration::from_millis(250);
const AUDIO_LIMIT: usize = 256;
const MEDIA_LIMIT: usize = 128;
pub(super) const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// A control message waiting this long means the client stopped reading. A count would also
/// trip on a burst, as a large patch sends when it starts.
const CONTROL_AGE: Duration = Duration::from_secs(5);
const STREAM_STOPPED_PREFIX: &str = r#"{"type":"StreamStopped""#;
const STATE_CHANGED_PREFIX: &str = r#"{"type":"StateChanged""#;

#[derive(serde::Deserialize)]
struct StoppedStream {
    data: StoppedStreamData,
}

#[derive(serde::Deserialize)]
struct StoppedStreamData {
    stream_id: u16,
}

struct Packet {
    message: Message,
    queued: Instant,
    key: Option<(u8, u16)>,
    barrier: Option<u16>,
    /// A refetch hint: one still queued already covers the same one sent again.
    refetch: bool,
}

#[derive(Default)]
struct Queue {
    control: VecDeque<Packet>,
    audio: VecDeque<Packet>,
    media: VecDeque<Packet>,
    pointers: VecDeque<(u32, Packet)>,
    bytes: usize,
    dropped: u64,
    closed: bool,
    senders: usize,
}

#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    ready: Notify,
}

pub(super) struct Outbox(Arc<Shared>);
pub(super) struct Output(Arc<Shared>);

pub(super) fn channel() -> (Outbox, Output) {
    let shared = Arc::new(Shared::default());
    shared
        .queue
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .senders = 1;
    (Outbox(shared.clone()), Output(shared))
}

fn packet(message: Message) -> Packet {
    let key = match &message {
        Message::Binary(bytes) if bytes.len() >= 4 => {
            Some((bytes[1], u16::from_le_bytes([bytes[2], bytes[3]])))
        }
        _ => None,
    };
    let barrier = match &message {
        Message::Text(text) if text.starts_with(STREAM_STOPPED_PREFIX) => {
            serde_json::from_str::<StoppedStream>(text.as_str())
                .ok()
                .map(|stopped| stopped.data.stream_id)
        }
        _ => None,
    };
    let refetch = matches!(&message, Message::Text(text) if text.starts_with(STATE_CHANGED_PREFIX));
    Packet {
        message,
        queued: Instant::now(),
        key,
        barrier,
        refetch,
    }
}

impl Packet {
    fn len(&self) -> usize {
        match &self.message {
            Message::Text(text) => text.len(),
            Message::Binary(bytes) | Message::Ping(bytes) | Message::Pong(bytes) => bytes.len(),
            Message::Close(_) => 128,
        }
    }
}

impl Queue {
    fn expire(&mut self, now: Instant) {
        for (queue, age) in [(&mut self.audio, AUDIO_AGE), (&mut self.media, MEDIA_AGE)] {
            queue.retain(|p| {
                let fresh = now.duration_since(p.queued) <= age;
                if !fresh {
                    self.bytes -= p.len();
                    self.dropped += 1;
                }
                fresh
            });
        }
    }

    fn push(&mut self, packet: Packet) -> Result<(), ()> {
        if self.closed {
            return Err(());
        }
        self.expire(packet.queued);
        let len = packet.len();
        if packet.key.is_none() {
            if len > BYTE_LIMIT || self.control_stalled(packet.queued) {
                tracing::warn!(
                    queued = self.control.len(),
                    "client stopped reading; closing"
                );
                self.closed = true;
                return Err(());
            }
            if self.queued_already(&packet) {
                return Ok(());
            }
            while self.bytes + len > BYTE_LIMIT {
                let Some(old) = self.media.pop_front().or_else(|| self.audio.pop_front()) else {
                    self.closed = true;
                    return Err(());
                };
                self.bytes -= old.len();
                self.dropped += 1;
            }
            self.bytes += len;
            self.control.push_back(packet);
            return Ok(());
        }
        let audio = packet
            .key
            .is_some_and(|(kind, _)| kind == FrameKind::AudioOpus as u8);
        if !audio && let Some(index) = self.media.iter().position(|old| old.key == packet.key) {
            self.refresh(index, packet);
            return Ok(());
        }
        let queue = if audio {
            &mut self.audio
        } else {
            &mut self.media
        };
        let limit = if audio { AUDIO_LIMIT } else { MEDIA_LIMIT };
        if len > FRAME_LIMIT || self.bytes + len > BYTE_LIMIT || queue.len() >= limit {
            self.dropped += 1;
            return Ok(());
        }
        self.bytes += len;
        queue.push_back(packet);
        Ok(())
    }

    /// Puts a newer frame of a stream where its queued one waits, so a stream that refreshes
    /// often keeps its turn on a slow link.
    fn refresh(&mut self, index: usize, packet: Packet) {
        self.dropped += 1;
        let Some(held) = self.media.get_mut(index) else {
            return;
        };
        let bytes = self.bytes - held.len() + packet.len();
        if packet.len() <= FRAME_LIMIT && bytes <= BYTE_LIMIT {
            self.bytes = bytes;
            *held = packet;
        }
    }

    fn control_stalled(&self, now: Instant) -> bool {
        self.control
            .front()
            .is_some_and(|oldest| now.duration_since(oldest.queued) > CONTROL_AGE)
    }

    fn queued_already(&self, packet: &Packet) -> bool {
        packet.refetch
            && self
                .control
                .iter()
                .any(|held| held.refetch && held.message == packet.message)
    }

    fn push_pointer(&mut self, peer: u32, packet: Packet) -> Result<(), ()> {
        if self.closed {
            return Err(());
        }
        let len = packet.len();
        if let Some((_, held)) = self.pointers.iter_mut().find(|(held, _)| *held == peer) {
            self.bytes -= held.len();
            self.dropped += 1;
            *held = packet;
        } else {
            self.pointers.push_back((peer, packet));
        }
        self.bytes += len;
        Ok(())
    }

    fn pop(&mut self) -> Option<Message> {
        self.expire(Instant::now());
        let control = self.control.iter().position(|p| {
            p.barrier.is_none_or(|id| {
                !self
                    .audio
                    .iter()
                    .chain(self.media.iter())
                    .any(|m| m.key.is_some_and(|(_, stream)| stream == id))
            })
        });
        let packet = control
            .and_then(|index| self.control.remove(index))
            .or_else(|| self.audio.pop_front())
            .or_else(|| self.pointers.pop_front().map(|(_, packet)| packet))
            .or_else(|| self.media.pop_front())?;
        self.bytes -= packet.len();
        Some(packet.message)
    }
}

impl Outbox {
    pub(super) fn dropped(&self, count: u64) {
        self.0
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .dropped += count;
    }

    pub(super) fn health(&self) -> sdrmm_wire::QueueHealth {
        let queue = self
            .0
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let oldest = queue
            .control
            .iter()
            .chain(queue.audio.iter())
            .chain(queue.media.iter())
            .map(|packet| packet.queued)
            .min();
        sdrmm_wire::QueueHealth {
            queued: queue.bytes as u64,
            capacity: BYTE_LIMIT as u64,
            oldest_ms: oldest.map_or(0.0, |time| time.elapsed().as_secs_f64() * 1000.0),
            dropped: queue.dropped,
        }
    }

    pub(super) fn send(&self, message: Message) -> Result<(), ()> {
        self.enqueue(packet(message))
    }

    pub(super) fn send_frame(&self, frame: Result<Vec<u8>, FrameError>) -> Result<(), ()> {
        match frame {
            Ok(bytes) => self.send(Message::Binary(bytes.into())),
            Err(refused) => {
                tracing::warn!(error = %refused, "a frame was refused at encode");
                self.dropped(1);
                Ok(())
            }
        }
    }

    pub(super) fn send_pointer(&self, peer: u32, message: Message) -> Result<(), ()> {
        let result = self
            .0
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push_pointer(peer, packet(message));
        self.0.ready.notify_one();
        result
    }

    fn enqueue(&self, packet: Packet) -> Result<(), ()> {
        let result = self
            .0
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(packet);
        self.0.ready.notify_one();
        result
    }
}

impl Output {
    pub(super) fn dropped(&self, count: u64) {
        self.0
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .dropped += count;
    }

    pub(super) async fn recv(&mut self) -> Option<Message> {
        loop {
            let ready = self.0.ready.notified();
            {
                let mut queue = self
                    .0
                    .queue
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if queue.closed {
                    return None;
                }
                if let Some(message) = queue.pop() {
                    return Some(message);
                }
                if queue.senders == 0 {
                    return None;
                }
            }
            ready.await;
        }
    }

    #[cfg(test)]
    pub(super) fn try_recv(&mut self) -> Result<Message, ()> {
        self.0
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop()
            .ok_or(())
    }
}

impl Clone for Outbox {
    fn clone(&self) -> Self {
        self.0
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .senders += 1;
        Self(self.0.clone())
    }
}

impl Drop for Outbox {
    fn drop(&mut self) {
        self.0
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .senders -= 1;
        self.0.ready.notify_one();
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        self.0
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .closed = true;
        self.0.ready.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn media(kind: FrameKind, id: u16, value: u8) -> Message {
        Message::Binary(vec![1, kind as u8, id as u8, (id >> 8) as u8, value].into())
    }

    #[tokio::test]
    async fn control_precedes_audio_and_visuals_keep_only_the_latest_per_stream() {
        let (tx, mut rx) = channel();
        tx.send(media(FrameKind::Spectrum, 1, 1)).expect("send");
        tx.send(media(FrameKind::Spectrum, 1, 2)).expect("replace");
        tx.send(media(FrameKind::AudioOpus, 2, 3)).expect("audio");
        tx.send(Message::Text("control".into())).expect("control");
        assert_eq!(rx.recv().await, Some(Message::Text("control".into())));
        assert_eq!(rx.recv().await, Some(media(FrameKind::AudioOpus, 2, 3)));
        assert_eq!(rx.recv().await, Some(media(FrameKind::Spectrum, 1, 2)));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn a_stream_that_refreshes_often_keeps_its_turn() {
        let mut queue = Queue::default();
        for (id, value) in [(1, 1), (2, 2), (1, 3)] {
            queue
                .push(packet(media(FrameKind::Spectrum, id, value)))
                .expect("queued");
        }
        assert_eq!((queue.bytes, queue.dropped), (10, 1));
        assert_eq!(queue.pop(), Some(media(FrameKind::Spectrum, 1, 3)));
        assert_eq!(queue.pop(), Some(media(FrameKind::Spectrum, 2, 2)));
        assert_eq!(queue.bytes, 0);
    }

    #[test]
    fn a_stale_frame_behind_a_refreshed_one_still_expires() {
        let mut queue = Queue::default();
        for id in [1, 2] {
            let mut old = packet(media(FrameKind::Spectrum, id, 0));
            old.queued -= MEDIA_AGE / 2;
            queue.push(old).expect("queued");
        }
        queue
            .push(packet(media(FrameKind::Spectrum, 1, 1)))
            .expect("refreshed");
        queue.expire(Instant::now() + MEDIA_AGE * 3 / 4);
        assert_eq!(queue.dropped, 2);
        assert_eq!(queue.media.len(), 1);
        assert_eq!(queue.bytes, 5);
    }

    #[tokio::test]
    async fn a_pointer_keeps_only_its_latest_position_and_never_closes_the_socket() {
        let (tx, mut rx) = channel();
        for step in 0..256 {
            tx.send_pointer(1, Message::Text(format!("a{step}").into()))
                .expect("pointer");
        }
        tx.send_pointer(2, Message::Text("b".into()))
            .expect("pointer");
        tx.send(Message::Text("control".into())).expect("control");
        assert_eq!(rx.recv().await, Some(Message::Text("control".into())));
        let last = format!("a{}", 256 - 1);
        assert_eq!(rx.recv().await, Some(Message::Text(last.into())));
        assert_eq!(rx.recv().await, Some(Message::Text("b".into())));
        assert!(rx.try_recv().is_err());
    }

    fn stream_stopped(stream_id: u16) -> Message {
        let event = sdrmm_wire::ServerEvent::StreamStopped {
            stream_id,
            kind: sdrmm_wire::StreamKind::Spectrum,
        };
        Message::Text(serde_json::to_string(&event).expect("json").into())
    }

    #[tokio::test]
    async fn a_stream_stops_behind_its_own_frames_and_ahead_of_everyone_else_s() {
        let (tx, mut rx) = channel();
        tx.send(media(FrameKind::Spectrum, 7, 1)).expect("send");
        tx.send(media(FrameKind::Spectrum, 8, 2)).expect("send");
        tx.send(stream_stopped(7)).expect("send");
        tx.send(Message::Text("control".into())).expect("send");

        assert_eq!(rx.recv().await, Some(Message::Text("control".into())));
        assert_eq!(rx.recv().await, Some(media(FrameKind::Spectrum, 7, 1)));
        assert_eq!(rx.recv().await, Some(stream_stopped(7)));
        assert_eq!(rx.recv().await, Some(media(FrameKind::Spectrum, 8, 2)));
    }

    #[test]
    fn stale_audio_is_discarded_and_a_stalled_client_closes_the_connection() {
        let mut queue = Queue::default();
        let mut old = packet(media(FrameKind::AudioOpus, 1, 0));
        old.queued -= AUDIO_AGE * 2;
        queue.push(old).expect("audio");
        assert!(queue.pop().is_none());
        assert_eq!(queue.dropped, 1);
        let mut waiting = packet(Message::Text("x".into()));
        waiting.queued -= CONTROL_AGE * 2;
        queue.push(waiting).expect("control");
        assert!(
            queue
                .push(packet(Message::Text("overflow".into())))
                .is_err()
        );
        assert!(queue.closed);
    }

    fn state_changed(scope: sdrmm_wire::StateScope) -> Message {
        let event = sdrmm_wire::ServerEvent::StateChanged { scope };
        Message::Text(serde_json::to_string(&event).expect("json").into())
    }

    #[test]
    fn a_burst_of_control_keeps_the_connection_and_queues_each_refetch_once() {
        let mut queue = Queue::default();
        for step in 0..1000 {
            queue
                .push(packet(Message::Text(format!("event {step}").into())))
                .expect("burst");
            queue
                .push(packet(state_changed(sdrmm_wire::StateScope::DeviceSet(9))))
                .expect("refetch");
        }
        queue
            .push(packet(state_changed(sdrmm_wire::StateScope::Arrays)))
            .expect("other scope");
        assert!(!queue.closed);
        assert_eq!(queue.control.len(), 1002);
        assert_eq!(queue.pop(), Some(Message::Text("event 0".into())));
        assert_eq!(
            queue.pop(),
            Some(state_changed(sdrmm_wire::StateScope::DeviceSet(9)))
        );
        queue
            .push(packet(state_changed(sdrmm_wire::StateScope::DeviceSet(9))))
            .expect("sent one is not held");
        assert_eq!(queue.control.len(), 1001);
    }

    #[test]
    fn bulky_frames_cannot_exceed_the_byte_budget_or_block_control() {
        let mut queue = Queue::default();
        for id in 0..32 {
            let mut bytes = vec![0; FRAME_LIMIT];
            bytes[..4].copy_from_slice(&[1, FrameKind::VideoJpeg as u8, id, 0]);
            queue
                .push(packet(Message::Binary(bytes.into())))
                .expect("nonblocking");
            assert!(queue.bytes <= BYTE_LIMIT);
        }
        queue
            .push(packet(Message::Text("stop".into())))
            .expect("control");
        assert_eq!(queue.pop(), Some(Message::Text("stop".into())));
        assert!(queue.dropped > 0);
    }
}
