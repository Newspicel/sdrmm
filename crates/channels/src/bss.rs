use sdrmm_decoder::registry::Native;
use sdrmm_wire::FilterSpec;
use sdrmm_wire::{HzRange, KindSpec, Modulation, SettingField, SignalSignature};
mod frame;
#[cfg(any(test, feature = "synth"))]
pub mod synth;
#[cfg(any(test, feature = "synth"))]
pub(crate) use frame::Compose;
mod model;
pub use model::*;
#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
mod tests;

use std::sync::LazyLock;

use num_complex::Complex;
use sdrmm_dsp::{SoftFrame, hdlc_fcs_ok, hdlc_repair};
use sdrmm_modem::{
    cpm::Mapping,
    packet::{PacketMode, PacketReceiver, RecentFrames, Unmended},
};
use sdrmm_wire::{ChannelDescriptor, ChannelSettings, DecoderEvent, DecoderFamily, EventKind};

use sdrmm_decoder::{
    Channel, ChannelCtx, ChannelError, ChannelOutputs, NativeChannel, check_input_rate,
};

const CHANNEL_TAPS: usize = 65;
const FCS_BYTES: usize = 2;
/// The marker and one field with a one-byte value.
const MIN_FRAME_BYTES: usize = 1 + 3 + FCS_BYTES;
const MAX_FRAME_BYTES: usize = 512;
const DEDUP_SAMPLES: u64 = 48_000;
/// How long a frame no lane mended waits for another lane to decode it before it counts as
/// rejected.
const SETTLE_SAMPLES: u64 = 9_600;
/// The bytes that name a frame across lanes: the marker and the sender's field.
const KEY_BYTES: usize = 9;

static DESCRIPTOR: LazyLock<ChannelDescriptor> = LazyLock::new(|| ChannelDescriptor {
    type_id: "bss".to_owned(),
    name: "BSS".to_owned(),
    summary: "Benshi handheld chat, positions and calls".to_owned(),
    family: DecoderFamily::AMATEUR,
    verification: sdrmm_wire::Verification::OnAir,
    bandwidth_hz: 12_500.0,
    input_rate_hz: 48_000.0,
    has_audio: false,
    emits: vec![EventKind::named("bss")],
    ..ChannelDescriptor::default()
});

pub struct BssChannel {
    receiver: PacketReceiver,
    listener: Listener,
    levels: Vec<f32>,
    binary: Mapping,
}

struct Listener {
    recent: RecentFrames,
    scratch: Vec<u8>,
    unmended: Unmended<KEY_BYTES>,
}

fn params(settings: &ChannelSettings) -> Result<BssParams, ChannelError> {
    let p: BssParams = sdrmm_decoder::settings_of(settings)?;
    let rate = DESCRIPTOR.input_rate_hz;
    if p.bandwidth_hz.is_finite() && p.bandwidth_hz > 0.0 && p.bandwidth_hz < rate {
        Ok(p)
    } else {
        Err(ChannelError::InvalidSettings(format!(
            "bss bandwidth must be in (0, {rate}) Hz, got {}",
            p.bandwidth_hz
        )))
    }
}

fn occupied_band(p: &BssParams) -> (f64, f64) {
    let half = p.bandwidth_hz / 2.0;
    (-half, half)
}

fn channel_filter(p: &BssParams) -> FilterSpec {
    let (_, half) = occupied_band(p);
    FilterSpec::lowpass(CHANNEL_TAPS, half)
}

fn body(frame: &[u8]) -> &[u8] {
    &frame[..frame.len().saturating_sub(FCS_BYTES)]
}

/// What a frame turned out to be.
enum Checked {
    Intact,
    Damaged,
    NotOurs,
}

impl Listener {
    /// Copies a frame that opens with the BSS marker into `scratch` with its FCS checked or
    /// its weakest bits repaired. Repair only runs on frames whose fields already line up, so
    /// noise does not buy CRC trials. A frame neither mends is ours, and damaged, when it opens
    /// with a readable sender.
    fn checked(&mut self, frame: SoftFrame<'_>) -> Checked {
        let bytes = frame.bytes;
        if bytes.first() != Some(&frame::MARKER) {
            return Checked::NotOurs;
        }
        if frame.whole && (hdlc_fcs_ok(bytes) || frame::lines_up(body(bytes))) {
            self.scratch.clear();
            self.scratch.extend_from_slice(bytes);
            if hdlc_fcs_ok(bytes) || hdlc_repair(&mut self.scratch, frame.reliability) {
                return Checked::Intact;
            }
        }
        if frame::heads_ours(body(bytes)) {
            Checked::Damaged
        } else {
            Checked::NotOurs
        }
    }

    fn hear(&mut self, frame: SoftFrame<'_>, out: &mut ChannelOutputs) {
        match self.checked(frame) {
            Checked::Intact => self.unmended.decoded(&self.scratch),
            Checked::Damaged => {
                self.unmended.failed(frame.bytes);
                return;
            }
            Checked::NotOurs => return,
        }
        if !self.recent.first(&self.scratch) {
            return;
        }
        match frame::parse(body(&self.scratch)) {
            Some(packet) => out.events.push(DecoderEvent::of(&packet)),
            None => out.reject(1),
        }
    }
}

impl NativeChannel for BssChannel {
    fn descriptor() -> &'static ChannelDescriptor {
        &DESCRIPTOR
    }

    fn new(ctx: ChannelCtx, settings: ChannelSettings) -> Result<Self, ChannelError> {
        check_input_rate(ctx, &DESCRIPTOR)?;
        params(&settings)?;
        Ok(Self {
            receiver: PacketReceiver::new(
                PacketMode::Afsk1200,
                ctx.input_rate,
                &(MIN_FRAME_BYTES..=MAX_FRAME_BYTES),
            ),
            listener: Listener {
                recent: RecentFrames::new(DEDUP_SAMPLES),
                scratch: Vec::with_capacity(MAX_FRAME_BYTES),
                unmended: Unmended::new(SETTLE_SAMPLES),
            },
            levels: Vec::new(),
            binary: Mapping::natural(2),
        })
    }
}

impl Channel for BssChannel {
    fn apply(
        &mut self,
        settings: ChannelSettings,
        _out: &mut ChannelOutputs,
    ) -> Result<(), ChannelError> {
        params(&settings).map(|_| ())
    }

    fn process(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs) {
        let Self {
            receiver,
            listener,
            levels,
            binary,
        } = self;
        listener.recent.advance(iq.len());
        out.reject(listener.unmended.advance(iq.len()));
        if !out.symbols.wanted() {
            receiver.process(iq, |frame| listener.hear(frame, out));
            return;
        }
        levels.clear();
        receiver.process_watched(iq, levels, |frame| listener.hear(frame, out));
        out.symbols
            .levels(levels, &[], binary, receiver.mode().baud(), 0.0);
    }
}

/// Where Benshi handhelds key up: the 2 m and 70 cm amateur bands and GMRS.
const BSS_BANDS: &[HzRange] = &[
    HzRange::mhz(144.0, 148.0),
    HzRange::mhz(420.0, 450.0),
    HzRange::mhz(462.5, 467.8),
];

fn bss_signatures() -> Vec<SignalSignature> {
    vec![
        SignalSignature::new(
            "BSS (AFSK over FM)",
            &[Modulation::Fm, Modulation::Fsk2],
            HzRange::new(6_000.0, 20_000.0),
            "audio tones inside an FM channel, at packet speed",
        )
        .symbol_rate(HzRange::new(1_000.0, 2_400.0))
        .deviation(HzRange::new(1_500.0, 5_000.0))
        .on(BSS_BANDS)
        .prior(0.8),
    ]
}

fn bss_trial() -> sdrmm_wire::SignalTrial {
    sdrmm_wire::SignalTrial::proven_by(EventKind::named("bss"))
}

pub(crate) fn bss_decoder() -> Native<BssParams> {
    let decoder = Native::new::<BssChannel>(occupied_band)
        .filter(|p| Ok(channel_filter(p)))
        .signatures(bss_signatures)
        .trial(bss_trial)
        .form(bss_form)
        .kinds(bss_kinds);
    cfg_select! {
        any(test, feature = "synth") => decoder.synth(synth::SIGNALS),
        _ => decoder,
    }
}

fn bss_form() -> Vec<SettingField> {
    vec![SettingField::bandwidth(&[12_500.0, 25_000.0])]
}

fn bss_kinds() -> Vec<KindSpec> {
    vec![bss_kind()]
}
