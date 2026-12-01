//! Wenet: Project Horus balloon pictures. 2-FSK at 115177 baud (RS232-framed) or 96000 baud
//! (Wenet v2), LDPC-coded 256-byte packets carrying SSDV picture packets and telemetry. Both
//! framings are searched at once.

use sdrmm_decoder::registry::Native;
use sdrmm_wire::{FilterSpec, HzRange, KindSpec, Modulation, SettingField, SignalSignature};
mod code;
mod demod;
pub(crate) mod frame;
mod model;
pub(crate) mod packet;
#[cfg(any(test, feature = "synth"))]
pub mod synth;
pub use model::*;

#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
mod tests;

use std::sync::LazyLock;

use demod::{CHUNK, FrontEnd, symbol_clock};
use frame::{Deframer, Outcome, PACKET_LEN};
use num_complex::Complex;
use packet::Payload;
use sdrmm_decoder::{
    Channel, ChannelCtx, ChannelError, ChannelOutputs, DecodedImage, NativeChannel, Pacing,
    PictureFeed, Progress, VideoPicture, check_input_rate,
};
use sdrmm_dsp::demod::sync::CrossingClock;
use sdrmm_modem::cpm::Mapping;
use sdrmm_modem::ssdv::{Assembler, Header, MAX_CALLSIGN, PacketChecker, write_callsign};
use sdrmm_wire::{ChannelDescriptor, ChannelSettings, DecoderEvent, DecoderFamily, EventContract};

/// Eight samples a symbol at the legacy rate, as the Wenet receiver runs.
pub(crate) const INPUT_RATE_HZ: f64 = 921_416.0;
const FILTER_TAPS: usize = 127;
const SIGNAL_LOSS_S: f64 = 5.0;
const PROGRESS_S: f64 = 1.0;
const SOURCE: &str = "wenet";
const WENET_BAND: &[HzRange] = &[HzRange::mhz(430.0, 450.0)];
/// One symbol in this many reaches the scope, some fourteen thousand a second.
const TAP_EVERY: usize = 8;
/// The largest picture a payload sends as Wenet ships: half a Pi camera's sensor a side, from
/// the HQ camera. A larger one, up to SSDV's 4080 a side, grows the canvas once as it starts.
const USUAL_PIXELS: usize = 2_016 * 1_520;
const MOST_CALLSIGN: usize = if MAX_CALLSIGN > packet::IMAGE_CALLSIGN_LEN {
    MAX_CALLSIGN
} else {
    packet::IMAGE_CALLSIGN_LEN
};

static DESCRIPTOR: LazyLock<ChannelDescriptor> = LazyLock::new(|| ChannelDescriptor {
    type_id: "wenet".to_owned(),
    name: "Wenet".to_owned(),
    summary: "Balloon pictures and telemetry".to_owned(),
    family: DecoderFamily::AMATEUR,
    verification: sdrmm_wire::Verification::OnAir,
    bandwidth_hz: 300_000.0,
    input_rate_hz: INPUT_RATE_HZ,
    has_audio: false,
    has_video: true,
    emits: vec![WenetTelemetry::KIND, WenetImage::KIND],
    ..ChannelDescriptor::default()
});

pub(crate) fn wenet_decoder() -> Native<WenetParams> {
    let decoder = Native::new::<WenetChannel>(|_| occupied_band())
        .filter(|_| Ok(channel_filter()))
        .home(443_500_000.0)
        .signatures(wenet_signatures)
        .form(wenet_form)
        .kinds(wenet_kinds);
    cfg_select! {
        any(test, feature = "synth") => decoder.synth(synth::SIGNALS),
        _ => decoder,
    }
}

pub(crate) fn wenet_form() -> Vec<SettingField> {
    Vec::new()
}

fn wenet_kinds() -> Vec<KindSpec> {
    model::wenet_kinds()
}

fn wenet_signatures() -> Vec<SignalSignature> {
    WenetMode::ALL
        .iter()
        .map(|&mode| {
            SignalSignature::new(
                "Wenet",
                &[Modulation::Fsk2],
                HzRange::new(180_000.0, 330_000.0),
                "Balloon picture downlink, 2-FSK near 100 kbaud",
            )
            .symbol_rate(HzRange::about(mode.baud(), 0.03))
            .on(WENET_BAND)
        })
        .collect()
}

pub(crate) fn occupied_band() -> (f64, f64) {
    let half = DESCRIPTOR.bandwidth_hz / 2.0;
    (-half, half)
}

pub(crate) fn channel_filter() -> FilterSpec {
    let (_, half) = occupied_band();
    FilterSpec::lowpass(FILTER_TAPS, half)
}

struct Lane {
    mode: WenetMode,
    clock: CrossingClock,
    deframer: Deframer,
}

/// The picture being drawn and what is known of it.
struct Picture {
    assembler: Assembler,
    mode: WenetMode,
    seq: u32,
    started: u64,
    last_packet: u64,
    feed: PictureFeed,
    frames_failed: u32,
    /// Whether the last event already shows every packet placed so far.
    reported: bool,
    finished: Option<(u32, u8)>,
}

impl Picture {
    fn new() -> Self {
        Self {
            assembler: Assembler::new().holding(USUAL_PIXELS),
            mode: WenetMode::Uart,
            seq: 0,
            started: 0,
            last_packet: 0,
            feed: PictureFeed::new(Pacing::Spaced((PROGRESS_S * INPUT_RATE_HZ) as u64)),
            frames_failed: 0,
            reported: true,
            finished: None,
        }
    }

    fn place(
        &mut self,
        packet: &[u8],
        header: &Header,
        mode: WenetMode,
        now: u64,
        out: &mut ChannelOutputs,
    ) {
        if self.finished == Some((header.callsign, header.image_id)) {
            return;
        }
        let current = self.assembler.header().copied();
        if current.is_none_or(|image| !image.same_image(header)) {
            self.finish(out);
            self.assembler.start(header);
            self.started = now;
            self.feed.restart();
        }
        self.mode = mode;
        self.last_packet = now;
        self.assembler.feed(packet, header);
        self.reported = false;
        if header.eoi {
            self.finish(out);
        }
    }

    fn draw(&self, header: &Header, picture: &mut VideoPicture) {
        picture.draw_from(
            header.width,
            header.height,
            self.assembler.luma(),
            self.assembler.rgb(),
        );
    }

    fn progress(&mut self, now: u64, out: &mut ChannelOutputs) {
        let Some(header) = self.assembler.header().copied() else {
            return;
        };
        let lines = usize::from(self.assembler.lines());
        if let Some(shown) = self.feed.redraw(out, Progress::at(lines, now)) {
            self.draw(&header, shown);
        }
    }

    /// Closes the picture: no later packet of it is placed.
    fn finish(&mut self, out: &mut ChannelOutputs) {
        let Some(header) = self.assembler.header().copied() else {
            return;
        };
        self.report(out);
        self.finished = Some((header.callsign, header.image_id));
        self.assembler.clear();
        self.frames_failed = 0;
    }

    /// Emits the picture as drawn so far and keeps it open, so packets heard after a fade or a
    /// retune still fill it.
    fn report(&mut self, out: &mut ChannelOutputs) {
        if self.reported {
            return;
        }
        let Some(header) = self.assembler.header().copied() else {
            return;
        };
        self.reported = true;
        let progress = self.assembler.progress();
        if progress.drawn > 0 {
            let picture = VideoPicture::drawn(|picture| self.draw(&header, picture));
            self.seq = self.seq.wrapping_add(1);
            let complete = self.assembler.is_complete();
            let lines = self.assembler.lines();
            let elapsed = self.last_packet.saturating_sub(self.started);
            out.events.push(DecoderEvent::of(&WenetImage {
                seq: self.seq,
                mode: self.mode,
                callsign: header.callsign(),
                image_id: header.image_id,
                width: header.width,
                height: header.height,
                lines,
                complete,
                duration_ms: (elapsed as f64 * 1_000.0 / INPUT_RATE_HZ) as u32,
                quality: header.quality,
                sampling: header.mcu_mode.label().to_owned(),
                packets: progress.packets,
                packets_lost: progress.lost,
                frames_failed: self.frames_failed,
            }));
            out.publish(DecodedImage {
                source: SOURCE.into(),
                mode: format!("SSDV {}", header.mcu_mode.label()),
                complete,
                lines,
                picture,
            });
        }
    }
}

/// The callsign last heard, in room held from the start.
struct Callsign {
    text: String,
    heard: bool,
}

impl Callsign {
    fn new() -> Self {
        Self {
            text: String::with_capacity(MOST_CALLSIGN),
            heard: false,
        }
    }

    fn hear(&mut self, text: &str) {
        self.text.clear();
        self.text.push_str(text);
        self.heard = true;
    }

    fn hear_packed(&mut self, code: u32) {
        write_callsign(code, &mut self.text);
        self.heard = true;
    }

    fn heard(&self) -> Option<String> {
        self.heard.then(|| self.text.clone())
    }
}

/// Where decoded frames go.
struct Sink {
    checker: PacketChecker,
    picture: Picture,
    callsign: Callsign,
    ssdv_callsign: Option<u32>,
}

impl Sink {
    fn on_packet(
        &mut self,
        mode: WenetMode,
        frame: &[u8; PACKET_LEN],
        now: u64,
        out: &mut ChannelOutputs,
    ) {
        match packet::parse(frame, mode) {
            Payload::Telemetry(mut telemetry) => {
                if let Some(callsign) = &telemetry.callsign {
                    self.callsign.hear(callsign);
                } else {
                    telemetry.callsign = self.callsign.heard();
                }
                out.events.push(DecoderEvent::of(&telemetry));
            }
            Payload::Ssdv => {
                let mut packet = *frame;
                let Ok(checked) = self.checker.check(&mut packet) else {
                    self.picture.frames_failed += 1;
                    out.reject(1);
                    return;
                };
                if self.ssdv_callsign != Some(checked.header.callsign) {
                    self.ssdv_callsign = Some(checked.header.callsign);
                    self.callsign.hear_packed(checked.header.callsign);
                }
                self.picture.place(&packet, &checked.header, mode, now, out);
            }
            Payload::Idle | Payload::Other => {}
        }
    }
}

/// The symbols of the lane that last decoded a packet, for the scope.
struct Scope {
    heard: usize,
    count: usize,
    tones: Mapping,
    levels: Vec<f32>,
}

impl Scope {
    fn hear(&mut self, lane: usize) {
        if lane != self.heard {
            self.heard = lane;
            self.levels.clear();
        }
    }

    fn keep(&mut self, lane: usize, symbol: f32) {
        if lane != self.heard || self.levels.len() == self.levels.capacity() {
            return;
        }
        self.count += 1;
        if self.count >= TAP_EVERY {
            self.count = 0;
            self.levels.push(symbol);
        }
    }
}

pub struct WenetChannel {
    front: FrontEnd,
    lanes: [Lane; 2],
    sink: Sink,
    scope: Scope,
    samples: u64,
}

impl WenetChannel {
    fn run_chunk(&mut self, chunk: &[Complex<f32>], out: &mut ChannelOutputs) {
        let wanted = out.symbols.wanted();
        self.scope.levels.clear();
        let audio = self.front.demodulate(chunk);
        for (offset, &sample) in audio.iter().enumerate() {
            for (index, lane) in self.lanes.iter_mut().enumerate() {
                let Some(symbol) = lane.clock.push(sample) else {
                    continue;
                };
                if wanted {
                    self.scope.keep(index, symbol);
                }
                if let Some(outcome) = lane.deframer.push(symbol) {
                    let now = self.samples + offset as u64;
                    match outcome {
                        Outcome::Decoded { .. } => {
                            self.scope.hear(index);
                            self.sink
                                .on_packet(lane.mode, lane.deframer.packet(), now, out);
                        }
                        Outcome::Failed => {
                            self.sink.picture.frames_failed += 1;
                            out.reject(1);
                        }
                    }
                }
            }
        }
        if wanted {
            self.tap_symbols(out);
        }
        self.samples += chunk.len() as u64;
        self.sink.picture.progress(self.samples, out);
        self.check_signal(out);
    }

    fn tap_symbols(&self, out: &mut ChannelOutputs) {
        let scope = &self.scope;
        out.symbols.levels(
            &scope.levels,
            &[],
            &scope.tones,
            self.lanes[scope.heard].mode.baud(),
            self.front.offset_hz(),
        );
    }

    fn check_signal(&mut self, out: &mut ChannelOutputs) {
        let picture = &mut self.sink.picture;
        let silent = self.samples.saturating_sub(picture.last_packet);
        if (silent as f64) >= SIGNAL_LOSS_S * INPUT_RATE_HZ {
            picture.report(out);
        }
    }
}

impl NativeChannel for WenetChannel {
    fn descriptor() -> &'static ChannelDescriptor {
        &DESCRIPTOR
    }

    fn new(ctx: ChannelCtx, settings: ChannelSettings) -> Result<Self, ChannelError> {
        check_input_rate(ctx, &DESCRIPTOR)?;
        sdrmm_decoder::settings_of::<WenetParams>(&settings)?;
        let code = frame::code();
        let lane = |mode: WenetMode| Lane {
            mode,
            clock: symbol_clock(INPUT_RATE_HZ, mode),
            deframer: Deframer::new(mode, code.parity_check()),
        };
        Ok(Self {
            front: FrontEnd::new(INPUT_RATE_HZ),
            lanes: [lane(WenetMode::Uart), lane(WenetMode::I2s)],
            sink: Sink {
                checker: PacketChecker::new(),
                picture: Picture::new(),
                callsign: Callsign::new(),
                ssdv_callsign: None,
            },
            scope: Scope {
                heard: 0,
                count: 0,
                tones: Mapping::natural(2),
                levels: Vec::with_capacity(CHUNK),
            },
            samples: 0,
        })
    }
}

impl Channel for WenetChannel {
    fn apply(
        &mut self,
        settings: ChannelSettings,
        _out: &mut ChannelOutputs,
    ) -> Result<(), ChannelError> {
        sdrmm_decoder::settings_of::<WenetParams>(&settings)?;
        Ok(())
    }

    fn retuned(&mut self, out: &mut ChannelOutputs) {
        self.sink.picture.report(out);
    }

    fn process(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs) {
        for chunk in iq.chunks(CHUNK) {
            self.run_chunk(chunk, out);
        }
    }
}
