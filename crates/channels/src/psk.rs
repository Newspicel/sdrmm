use sdrmm_decoder::registry::Native;
use sdrmm_wire::FilterSpec;
use sdrmm_wire::{Control, EventContract, KindSpec, SettingField};
use sdrmm_wire::{HzRange, Modulation, SignalSignature};
mod encoder;
mod model;
mod qpsk;
pub(crate) use encoder::psk_encoder;
pub use encoder::{PskEncoderSettings, PskModulator};
#[cfg(any(test, feature = "synth"))]
pub mod synth;
pub use model::*;
use std::sync::LazyLock;

use num_complex::Complex;
use sdrmm_dsp::coding::fec::conv::{STREAM_DEPTH, StreamViterbi5};
use sdrmm_modem::{
    constellation::tables,
    linear::{
        CarrierLoop, DifferentialDetector, LinearDemod, LinearParams, LinearTiming, PhaseDetector,
    },
    pulse::{self, Norm},
    varicode::VaricodeDecoder,
};
use sdrmm_wire::{ChannelDescriptor, ChannelSettings, DecoderEvent, DecoderFamily};

use sdrmm_decoder::{
    Channel, ChannelCtx, ChannelError, ChannelOutputs, NativeChannel, check_input_rate,
};

const INPUT_RATE_HZ: f64 = 8_000.0;
const FILTER_TAPS: usize = 257;
const TEXT_FLUSH_CHARS: usize = 64;
const BANDWIDTH_FACTOR: f64 = 1.3;
const LOCK_RATE: f32 = 0.01;
const LOCK_MIN: f32 = 0.78;
const LOCK_SETTLE_SYMBOLS: u32 = 64;
const IDLE_BITS: usize = 12;
const LEVEL_RATE: f32 = 0.05;

static DESCRIPTOR: LazyLock<ChannelDescriptor> = LazyLock::new(|| ChannelDescriptor {
    type_id: "psk".to_owned(),
    name: "PSK".to_owned(),
    summary: "PSK31 to PSK250 keyboard chat".to_owned(),
    family: DecoderFamily::AMATEUR,
    verification: sdrmm_wire::Verification::OnAir,
    bandwidth_hz: 650.0,
    input_rate_hz: INPUT_RATE_HZ,
    has_audio: false,
    emits: vec![PskText::KIND],
    ..ChannelDescriptor::default()
});

fn params(settings: &ChannelSettings) -> Result<PskParams, ChannelError> {
    sdrmm_decoder::settings_of::<PskParams>(settings)
}

const fn phases(modulation: PskModulation) -> u32 {
    match modulation {
        PskModulation::Bpsk => 2,
        PskModulation::Qpsk => 4,
    }
}

fn demodulator(p: PskParams) -> Result<LinearDemod, ChannelError> {
    let baud = p.baud.rate();
    let m = phases(p.modulation);
    let sps = (INPUT_RATE_HZ / baud).round() as usize;
    let constellation = tables::psk(m)
        .map_err(|error| ChannelError::InvalidSettings(format!("PSK table: {error}")))?;
    let pulse = pulse::root_raised_cosine(sps as f64, 1.0, 4, Norm::Energy);
    let params = LinearParams::new(constellation, pulse.clone(), sps)
        .map_err(|error| ChannelError::InvalidSettings(format!("PSK waveform: {error}")))?;
    let carrier = CarrierLoop::new(PhaseDetector::MthPower { m }, 0.01).with_frequency_aid(0.01);
    Ok(LinearDemod::new(
        &params,
        &pulse,
        LinearTiming::CONTINUOUS,
        Some(carrier),
    ))
}

pub(crate) fn occupied_band(p: PskParams) -> (f64, f64) {
    let half = p.baud.rate() * BANDWIDTH_FACTOR;
    (-half, half)
}

pub(crate) fn channel_filter(p: PskParams) -> FilterSpec {
    let (_, half) = occupied_band(p);
    FilterSpec::lowpass(FILTER_TAPS, half)
}

pub struct PskChannel {
    demod: LinearDemod,
    differential: DifferentialDetector,
    decoder: VaricodeText,
    viterbi: StreamViterbi5,
    baud: PskBaud,
    modulation: PskModulation,
    invert: bool,
    /// The mean size of a differential product, where a QPSK soft value is fully sure.
    level: f32,
    /// Lock per symbol, newest lowest, so a QPSK bit is judged by the lock of its own symbol.
    lock_history: u64,
    symbols: Vec<Complex<f32>>,
    products: Vec<Complex<f32>>,
    /// The most samples one block carries, for the demodulator a settings change builds.
    block: usize,
    lock: f32,
    symbols_seen: u32,
}

impl NativeChannel for PskChannel {
    fn descriptor() -> &'static ChannelDescriptor {
        &DESCRIPTOR
    }
    fn new(ctx: ChannelCtx, settings: ChannelSettings) -> Result<Self, ChannelError> {
        check_input_rate(ctx, &DESCRIPTOR)?;
        let params = params(&settings)?;
        Ok(Self {
            demod: demodulator(params)?.holding(ctx.largest_block),
            differential: DifferentialDetector::new(),
            decoder: VaricodeText::default(),
            viterbi: StreamViterbi5::new(&qpsk::POLYS),
            baud: params.baud,
            modulation: params.modulation,
            invert: params.invert,
            level: 0.0,
            lock_history: 0,
            symbols: ctx.block(),
            products: ctx.block(),
            block: ctx.largest_block,
            lock: 0.0,
            symbols_seen: 0,
        })
    }
}

impl Channel for PskChannel {
    fn apply(
        &mut self,
        settings: ChannelSettings,
        out: &mut ChannelOutputs,
    ) -> Result<(), ChannelError> {
        let params = params(&settings)?;
        self.demod = demodulator(params)?.holding(self.block);
        self.baud = params.baud;
        self.modulation = params.modulation;
        self.invert = params.invert;
        self.restart(out);
        Ok(())
    }

    fn retuned(&mut self, out: &mut ChannelOutputs) {
        if let Some(text) = self.decoder.cut() {
            self.emit(text, out);
        }
    }

    fn process(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs) {
        self.symbols.clear();
        self.demod.process(iq, &mut self.symbols);
        let baud = self.baud.rate();
        out.symbols.linear(
            &self.symbols,
            self.demod.params().constellation(),
            baud,
            self.demod.carrier_freq_cycles_per_symbol() * baud,
        );
        self.products.clear();
        self.differential.process(&self.symbols, &mut self.products);
        for index in 0..self.products.len() {
            let product = self.products[index];
            let locked = self.track_lock(product);
            let (bit, locked) = match self.modulation {
                PskModulation::Bpsk => (Some((product.re >= 0.0) != self.invert), locked),
                PskModulation::Qpsk => (self.qpsk_bit(product), self.delayed_lock(locked)),
            };
            if let Some(text) = bit.and_then(|bit| self.decoder.feed(bit, locked)) {
                self.emit(text, out);
            }
        }
    }
}

impl PskChannel {
    /// Folds one product's fit to the constellation into the lock, and says whether it holds.
    fn track_lock(&mut self, product: Complex<f32>) -> bool {
        self.symbols_seen = self.symbols_seen.saturating_add(1);
        let rate = LOCK_RATE.max(1.0 / self.symbols_seen as f32);
        let fit = match self.modulation {
            PskModulation::Bpsk => binary_phase_fit(product),
            PskModulation::Qpsk => binary_phase_fit(product * product),
        };
        self.lock += rate * (fit - self.lock);
        self.symbols_seen >= LOCK_SETTLE_SYMBOLS && self.lock >= LOCK_MIN
    }

    /// The Varicode bit the code releases a fixed depth behind this product; the lower
    /// sideband turns the other way.
    fn qpsk_bit(&mut self, product: Complex<f32>) -> Option<bool> {
        let rate = LEVEL_RATE.max(1.0 / self.symbols_seen.max(1) as f32);
        self.level += rate * (product.norm() - self.level);
        let product = if self.invert { product.conj() } else { product };
        self.viterbi.push(&qpsk::soft_dibit(product, self.level))
    }

    /// The lock as it stood when the symbol the Viterbi decoder now releases came in.
    fn delayed_lock(&mut self, locked: bool) -> bool {
        self.lock_history = self.lock_history << 1 | u64::from(locked);
        self.lock_history >> (STREAM_DEPTH - 1) & 1 == 1
    }

    /// Starts reading afresh under new settings, handing out the line read so far.
    fn restart(&mut self, out: &mut ChannelOutputs) {
        self.demod.reset();
        self.differential.reset();
        self.viterbi.reset();
        self.level = 0.0;
        self.lock_history = 0;
        self.retuned(out);
        self.symbols.clear();
        self.products.clear();
        self.lock = 0.0;
        self.symbols_seen = 0;
    }

    fn emit(&self, text: String, out: &mut ChannelOutputs) {
        out.events.push(DecoderEvent::of(&PskText {
            baud: self.baud,
            modulation: self.modulation,
            text,
        }));
    }
}

fn binary_phase_fit(product: Complex<f32>) -> f32 {
    let magnitude = product.norm();
    if magnitude > 0.0 {
        product.re.abs() / magnitude
    } else {
        0.0
    }
}

struct VaricodeText {
    decoder: VaricodeDecoder,
    text: String,
    zeros: usize,
    locked: bool,
}

/// Starts with room for a whole line, so its first character grows nothing.
impl Default for VaricodeText {
    fn default() -> Self {
        Self {
            decoder: VaricodeDecoder::default(),
            text: String::with_capacity(4 * TEXT_FLUSH_CHARS),
            zeros: 0,
            locked: false,
        }
    }
}

impl VaricodeText {
    /// Losing lock flushes the line at once. A line read without lock is dropped, and an idle
    /// run clears it, so noise before an over never prefixes its first line.
    fn feed(&mut self, bit: bool, locked: bool) -> Option<String> {
        let lost = self.locked && !locked;
        self.locked = locked;
        self.zeros = if bit { 0 } else { self.zeros.saturating_add(1) };
        if !locked && !lost && self.zeros >= IDLE_BITS {
            self.text.clear();
        }
        self.text.extend(self.decoder.push(bit));
        let line_end = self.text.ends_with('\n') || self.text.ends_with('\r');
        let full = line_end || self.text.chars().count() >= TEXT_FLUSH_CHARS;
        if self.text.is_empty() || !(lost || full) {
            return None;
        }
        let text = (locked || lost).then(|| self.text.clone());
        self.text.clear();
        text
    }

    /// The line read so far under lock, and a fresh start in the room it already holds.
    fn cut(&mut self) -> Option<String> {
        let text = (self.locked && !self.text.is_empty()).then(|| self.text.clone());
        self.decoder = VaricodeDecoder::default();
        self.text.clear();
        self.zeros = 0;
        self.locked = false;
        text
    }
}

const PSK_SPOTS: &[HzRange] = &[
    HzRange::spot_khz(3_580.0, 3.0),
    HzRange::spot_khz(7_040.0, 3.0),
    HzRange::spot_khz(7_070.0, 3.0),
    HzRange::spot_khz(10_142.0, 3.0),
    HzRange::spot_khz(14_070.0, 3.0),
    HzRange::spot_khz(18_100.0, 3.0),
    HzRange::spot_khz(21_070.0, 3.0),
    HzRange::spot_khz(24_920.0, 3.0),
    HzRange::spot_khz(28_120.0, 3.0),
];

fn psk_signatures() -> Vec<SignalSignature> {
    vec![
        SignalSignature::new(
            "PSK31",
            &[Modulation::Psk2],
            HzRange::new(20.0, 120.0),
            "31.25 baud phase reversals in a 60 Hz slot",
        )
        .symbol_rate(HzRange::about(31.25, 0.1))
        .on(PSK_SPOTS),
        SignalSignature::new(
            "PSK63",
            &[Modulation::Psk2],
            HzRange::new(50.0, 200.0),
            "62.5 baud phase reversals in a 120 Hz slot",
        )
        .symbol_rate(HzRange::about(62.5, 0.1))
        .on(PSK_SPOTS),
        SignalSignature::new(
            "PSK125",
            &[Modulation::Psk2],
            HzRange::new(100.0, 400.0),
            "125 baud phase reversals in a 250 Hz slot",
        )
        .symbol_rate(HzRange::about(125.0, 0.1))
        .on(PSK_SPOTS),
    ]
}

pub(crate) fn psk_decoder() -> Native<PskParams> {
    let decoder = Native::new::<PskChannel>(|p| occupied_band(*p))
        .lossless("its text carries no check")
        .filter(|p| Ok(channel_filter(*p)))
        .home(14_070_000.0)
        .signatures(psk_signatures)
        .form(psk_form)
        .kinds(psk_kinds);
    cfg_select! {
        any(test, feature = "synth") => decoder.synth(synth::SIGNALS),
        _ => decoder,
    }
}

fn baud_field() -> SettingField {
    SettingField::new("baud", "Mode", Control::choice::<PskBaud>()).title("PSK symbol rate")
}

fn modulation_field() -> SettingField {
    SettingField::new(
        "modulation",
        "Modulation",
        Control::choice::<PskModulation>(),
    )
    .title("BPSK, or QPSK with error correction")
}

pub(crate) fn psk_form() -> Vec<SettingField> {
    vec![
        baud_field(),
        modulation_field(),
        SettingField::invert().title("BPSK: flip bits. QPSK: lower sideband"),
    ]
}

fn psk_kinds() -> Vec<KindSpec> {
    vec![psk_kind()]
}

#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
mod tests {
    use sdrmm_modem::varicode::VARICODE;
    use sdrmm_wire::ChannelParams;

    use super::*;
    use crate::synth;
    use sdrmm_decoder_test_support::settings;

    #[test]
    fn decoder_recovers_varicode_and_flushes_a_line() {
        let mut decoder = VaricodeText::default();
        let mut output = None;
        for ch in "CQ de DL1ABC\n".bytes() {
            for bit in VARICODE[usize::from(ch)].bytes().chain(*b"00") {
                output = decoder.feed(bit == b'1', true).or(output);
            }
        }
        assert_eq!(output.as_deref(), Some("CQ de DL1ABC\n"));
    }

    fn decoded(baud: PskBaud, iq: &[Complex<f32>]) -> Vec<PskText> {
        decoded_as(
            PskParams {
                baud,
                ..PskParams::default()
            },
            iq,
        )
    }

    fn decoded_as(params: PskParams, iq: &[Complex<f32>]) -> Vec<PskText> {
        let mut channel = PskChannel::new(
            ChannelCtx::at(INPUT_RATE_HZ),
            settings(ChannelParams::of(&params).expect("psk settings")),
        )
        .unwrap();
        let mut out = ChannelOutputs::default();
        for block in iq.chunks(997) {
            channel.process(block, &mut out);
        }
        out.events
            .into_iter()
            .filter_map(|event| event.read::<PskText>())
            .collect()
    }

    #[test]
    fn a_quiet_band_decodes_to_nothing() {
        for seed in [0x0c0f_fee1, 0x1234_5678, 0xdead_beef] {
            let mut iq = sdrmm_modem::synth::silence((30.0 * INPUT_RATE_HZ) as usize);
            sdrmm_modem::synth::add_noise(&mut iq, seed, 0.3);
            assert_eq!(
                decoded(PskBaud::Psk31, &iq),
                Vec::new(),
                "seed {seed:#x} read text out of noise"
            );
        }
    }

    #[test]
    fn a_quiet_band_decodes_to_nothing_as_qpsk() {
        let params = PskParams {
            modulation: PskModulation::Qpsk,
            ..PskParams::default()
        };
        for seed in [0x0c0f_fee1, 0x1234_5678, 0xdead_beef] {
            assert_eq!(
                decoded_as(params, &noise(30.0, seed)),
                Vec::new(),
                "seed {seed:#x} read text out of noise"
            );
        }
    }

    #[test]
    fn every_baud_fixture_decodes_across_ragged_blocks() {
        for baud in [
            PskBaud::Psk31,
            PskBaud::Psk63,
            PskBaud::Psk125,
            PskBaud::Psk250,
        ] {
            let iq = synth::psk::transmission("CQ de DL1ABC\n", baud.rate())
                .expect("a synthetic signal");
            let events = decoded(baud, &iq);
            let text: String = events.iter().map(|e| e.text.as_str()).collect();
            assert!(text.contains("DL1ABC"), "{baud:?} decoded {text:?}");
            assert!(events.iter().all(|e| e.baud == baud), "{baud:?} tagging");
        }
    }

    fn noise(seconds: f64, seed: u32) -> Vec<Complex<f32>> {
        let mut iq = sdrmm_modem::synth::silence((seconds * INPUT_RATE_HZ) as usize);
        sdrmm_modem::synth::add_noise(&mut iq, seed, 0.3);
        iq
    }

    #[test]
    fn an_over_ending_without_a_newline_still_emits_its_line() {
        let mut iq = synth::psk::transmission("CQ de DL1ABC", PskBaud::Psk31.rate())
            .expect("a synthetic signal");
        iq.extend(noise(20.0, 0x0c0f_fee1));
        let text: String = decoded(PskBaud::Psk31, &iq)
            .iter()
            .map(|e| e.text.as_str())
            .collect();
        assert!(text.contains("DL1ABC"), "decoded {text:?}");
    }

    #[test]
    fn noise_before_an_over_adds_no_prefix() {
        let line = "CQ de DL1ABC\n";
        let mut iq = noise(10.0, 0x1234_5678);
        let over =
            synth::psk::transmission(line, PskBaud::Psk31.rate()).expect("a synthetic signal");
        iq.extend(over);
        let text: String = decoded(PskBaud::Psk31, &iq)
            .iter()
            .map(|e| e.text.as_str())
            .collect();
        assert!(text.ends_with("DL1ABC\n"), "decoded {text:?}");
        assert!(text.len() <= line.len(), "noise prefix in {text:?}");
    }

    #[test]
    fn occupied_band_tracks_the_selected_baud() {
        for baud in [PskBaud::Psk31, PskBaud::Psk250] {
            let (low, high) = occupied_band(PskParams {
                baud,
                ..PskParams::default()
            });
            assert!(
                (high - baud.rate() * BANDWIDTH_FACTOR).abs() < 1e-9,
                "{baud:?}"
            );
            assert!((low + high).abs() < 1e-9, "{baud:?}");
            assert!(
                high * 2.0 <= DESCRIPTOR.bandwidth_hz,
                "{baud:?} fits nominal"
            );
        }
    }
}
