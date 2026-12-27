mod rsu;

use num_complex::Complex;
use sdrmm_decoder::Tally;
use sdrmm_dsp::crc16_x25;
use serde_json::Value;

use super::{
    acars_block::AcarsBlock,
    coherent::CoherentMskDemod,
    decoder::CHANNEL_RATE,
    demod::MskDemod,
    frame::{Scrambler, UW, deinterleave, pack_lsb_first_into},
    su::{self, AeroUserData, Reassembler},
};
use sdrmm_dsp::SoftViterbi;

pub(super) use rsu::R_SU_LEN;
#[cfg(test)]
pub(super) use rsu::build_r_sus;

const UW_TOLERANCE: u32 = 4;
const UW_SEARCH_BITS: usize = 300;
const SECTION1_CODED: usize = 64 * 5;
const GROUP_CODED: usize = 64 * 3;
const QUIET_SAMPLES: u32 = 256;
const MAX_BURST_SECONDS: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BurstChannel {
    R,
    T,
}

pub(super) struct BurstResult {
    pub users: Vec<AeroUserData>,
    pub su_events: Vec<Value>,
    pub is_t: bool,
    pub fec_corrected: u32,
}

pub(super) struct BurstPacketizer {
    viterbi: SoftViterbi,
    t_reassembler: Reassembler,
    r_reassembler: rsu::RIsuReassembler,
    coded: Vec<f32>,
    deleaved: Vec<f32>,
    decoded: Vec<u8>,
    recoded: Vec<u8>,
    bytes: Vec<u8>,
}

fn find_uw(bits: &[(f32, u8)]) -> Option<usize> {
    let mut shift = 0u32;
    for (index, &(_, hard)) in bits.iter().enumerate().take(UW_SEARCH_BITS + 32) {
        shift = (shift << 1) | u32::from(hard);
        if index >= 31 && (shift ^ UW).count_ones() <= UW_TOLERANCE {
            return Some(index + 1);
        }
    }
    None
}

impl BurstPacketizer {
    pub(super) fn new() -> Self {
        Self {
            viterbi: SoftViterbi::k7(),
            t_reassembler: Reassembler::default(),
            r_reassembler: rsu::RIsuReassembler::default(),
            coded: Vec::new(),
            deleaved: Vec::new(),
            decoded: Vec::new(),
            recoded: Vec::new(),
            bytes: Vec::new(),
        }
    }

    /// Messages the T and R reassembly lost since the last call.
    pub(super) fn take_lost(&mut self) -> Tally {
        std::mem::take(&mut self.t_reassembler.lost) + std::mem::take(&mut self.r_reassembler.lost)
    }

    pub(super) fn process(&mut self, bits: &[(f32, u8)]) -> Option<BurstResult> {
        let start = find_uw(bits)?;
        if bits.len() - start < SECTION1_CODED {
            return None;
        }
        self.coded.clear();
        self.coded
            .extend(bits[start..].iter().map(|&(soft, _)| soft));
        self.deleaved.clear();
        deinterleave(&self.coded[..SECTION1_CODED], 5, &mut self.deleaved);
        let mut offset = SECTION1_CODED;
        while offset + GROUP_CODED <= self.coded.len() {
            deinterleave(
                &self.coded[offset..offset + GROUP_CODED],
                3,
                &mut self.deleaved,
            );
            offset += GROUP_CODED;
        }
        self.viterbi.decode_into(&self.deleaved, &mut self.decoded);
        self.viterbi.encode_into(&self.decoded, &mut self.recoded);
        let fec_corrected = self
            .recoded
            .iter()
            .zip(&self.deleaved)
            .filter(|&(&bit, &soft)| bit != u8::from(soft >= 0.0))
            .count() as u32;
        Scrambler::new().apply(&mut self.decoded);
        pack_lsb_first_into(&self.decoded, &mut self.bytes);
        let bytes = self.bytes.as_slice();
        if bytes.len() >= 6 && crc16_x25(&bytes[..4]) == u16::from_le_bytes([bytes[4], bytes[5]]) {
            return Some(t_burst(&mut self.t_reassembler, bytes, fec_corrected));
        }
        let unit = bytes.get(..R_SU_LEN)?;
        if !rsu::r_su_crc_ok(unit) {
            return None;
        }
        Some(BurstResult {
            users: self.r_reassembler.push(unit).into_iter().collect(),
            su_events: rsu::parse_r_su(unit).into_iter().collect(),
            is_t: false,
            fec_corrected,
        })
    }
}

fn t_burst(reassembler: &mut Reassembler, bytes: &[u8], fec_corrected: u32) -> BurstResult {
    let mut users = Vec::new();
    let mut su_events = Vec::new();
    for unit in bytes[6..].as_chunks::<{ su::SU_LEN }>().0 {
        if !su::su_crc_ok(unit) {
            break;
        }
        su_events.extend(su::parse_p_su(unit));
        users.extend(reassembler.push(unit));
    }
    BurstResult {
        users,
        su_events,
        is_t: true,
        fec_corrected,
    }
}

/// Opens on a rise over the noise floor and closes on quiet or at `max_samples`, gathering each
/// burst in one buffer reserved up front.
pub(super) struct BurstGate {
    noise: f32,
    power: f32,
    burst_power: f32,
    buffer: Vec<Complex<f32>>,
    open: bool,
    quiet: u32,
    max_samples: usize,
}

impl BurstGate {
    pub(super) fn new(max_samples: usize) -> Self {
        Self {
            noise: 1e-6,
            power: 0.0,
            burst_power: 0.0,
            buffer: Vec::with_capacity(max_samples + 1),
            open: false,
            quiet: 0,
            max_samples,
        }
    }

    /// Takes one sample; true when it closes a burst, which [`BurstGate::burst`] then holds.
    pub(super) fn push(&mut self, sample: Complex<f32>) -> bool {
        let power = sample.norm_sqr();
        self.power += 0.2 * (power - self.power);
        if !self.open {
            self.noise += 1e-4 * (power - self.noise);
            if self.power > self.noise * 8.0 {
                self.open = true;
                self.buffer.clear();
                self.burst_power = self.power;
                self.quiet = 0;
            }
            return false;
        }
        self.buffer.push(sample);
        let length = self.buffer.len();
        self.burst_power += 0.01 * (self.power - self.burst_power).max(0.0);
        if self.power < self.burst_power * 0.1 {
            self.quiet += 1;
        } else {
            self.quiet = 0;
        }
        if length > self.max_samples {
            self.noise = mean_power(&self.buffer);
        }
        self.open = self.quiet <= QUIET_SAMPLES && length <= self.max_samples;
        !self.open
    }

    /// The last burst the gate closed.
    pub(super) fn burst(&self) -> &[Complex<f32>] {
        &self.buffer
    }
}

/// Mean power. A gate open for its longest run never fell quiet, so this is its noise floor.
fn mean_power(samples: &[Complex<f32>]) -> f32 {
    samples.iter().map(Complex::norm_sqr).sum::<f32>() / samples.len().max(1) as f32
}

fn cfo_remove(
    samples: &[Complex<f32>],
    bit_rate: f64,
    smoothed: &mut Vec<f32>,
    shifted: &mut Vec<Complex<f32>>,
) -> bool {
    let samples_per_bit = CHANNEL_RATE / bit_rate;
    let window = (30.0 * samples_per_bit) as usize;
    if samples.len() < window + 16 {
        return false;
    }
    let mut average = 0.0f32;
    smoothed.clear();
    smoothed.extend(samples.iter().map(|sample| {
        average += 0.1 * (sample.norm_sqr() - average);
        average
    }));
    let peak = smoothed.iter().copied().fold(0.0f32, f32::max);
    let start = smoothed
        .iter()
        .position(|&power| power > 0.5 * peak)
        .unwrap_or(0);
    let lead = (2.0 * samples_per_bit) as usize;
    let skip = (start + lead).min(samples.len().saturating_sub(window));
    let cfo = samples[skip..skip + window]
        .windows(2)
        .fold(Complex::new(0.0f32, 0.0), |sum, pair| {
            sum + pair[1] * pair[0].conj()
        })
        .arg();
    let from = start.saturating_sub(lead);
    let mut phase = 0.0f32;
    shifted.clear();
    shifted.extend(samples[from..].iter().map(|&sample| {
        let mixed = sample * Complex::from_polar(1.0, -phase);
        phase += cfo;
        mixed
    }));
    shifted.extend(std::iter::repeat_n(Complex::new(0.0, 0.0), 256));
    true
}

struct RateDemods {
    bit_rate: u32,
    incoherent: MskDemod,
    coherent: CoherentMskDemod,
    smoothed: Vec<f32>,
    shifted: Vec<Complex<f32>>,
    bits: Vec<(f32, u8)>,
}

impl RateDemods {
    fn new(bit_rate: u32) -> Self {
        let rate = f64::from(bit_rate);
        Self {
            bit_rate,
            incoherent: MskDemod::new(CHANNEL_RATE, rate),
            coherent: CoherentMskDemod::new(CHANNEL_RATE, rate),
            smoothed: Vec::new(),
            shifted: Vec::new(),
            bits: Vec::new(),
        }
    }

    fn demod(&mut self, samples: &[Complex<f32>], coherent: bool) -> &[(f32, u8)] {
        self.bits.clear();
        if !cfo_remove(
            samples,
            f64::from(self.bit_rate),
            &mut self.smoothed,
            &mut self.shifted,
        ) {
            return &self.bits;
        }
        if coherent {
            self.coherent.reset();
            self.coherent.process(&self.shifted, &mut self.bits);
        } else {
            self.incoherent.reset();
            self.incoherent.process(&self.shifted, &mut self.bits);
        }
        &self.bits
    }

    fn raw(&self, coherent: bool) -> &[f32] {
        if coherent {
            self.coherent.raw()
        } else {
            self.incoherent.raw()
        }
    }
}

pub(super) struct BurstEvent {
    pub user: Option<AeroUserData>,
    /// The ACARS block in `user`, joined to the ones before it by the receiver.
    pub acars: Option<AcarsBlock>,
    pub su_event: Option<Value>,
    pub bit_rate: u32,
    pub channel: BurstChannel,
    pub fec_corrected: u32,
}

pub(super) struct AeroBurstDecoder {
    gate: BurstGate,
    packetizers: [BurstPacketizer; 2],
    demods: [RateDemods; 2],
    shown: Vec<f32>,
    shown_rate: u32,
}

impl AeroBurstDecoder {
    pub(super) fn new() -> Self {
        Self {
            gate: BurstGate::new(MAX_BURST_SECONDS * CHANNEL_RATE as usize),
            packetizers: [BurstPacketizer::new(), BurstPacketizer::new()],
            demods: [RateDemods::new(600), RateDemods::new(1200)],
            shown: Vec::new(),
            shown_rate: 0,
        }
    }

    /// The bit decisions of this block's last decoded burst over their mean level, and its rate.
    pub(super) fn shown(&self) -> (&[f32], u32) {
        (&self.shown, self.shown_rate)
    }

    /// Keeps the unique word and first coded section: bits the burst surely carries, without the
    /// unmodulated preamble or the silence the gate kept around it.
    fn show(&mut self, raw_from: usize, coherent: bool) {
        let demods = &self.demods[raw_from];
        let start = find_uw(&demods.bits).map_or(0, |end| end.saturating_sub(32));
        let raw = demods.raw(coherent);
        let raw = &raw[start.min(raw.len())..(start + 32 + SECTION1_CODED).min(raw.len())];
        let level = raw.iter().map(|v| v.abs()).sum::<f32>() / raw.len().max(1) as f32;
        let scale = 1.0 / level.max(f32::MIN_POSITIVE);
        self.shown.clear();
        self.shown.extend(raw.iter().map(|v| v * scale));
        self.shown_rate = demods.bit_rate;
    }

    /// Decodes the bursts `input` completes, booking one that carried a unique word but passed no
    /// CRC in `losses`.
    pub(super) fn process(
        &mut self,
        input: &[Complex<f32>],
        losses: &mut Tally,
    ) -> Vec<BurstEvent> {
        let mut out = Vec::new();
        self.shown.clear();
        for &sample in input {
            if self.gate.push(sample)
                && let Some((index, coherent)) = self.decode(&mut out, losses)
            {
                self.show(index, coherent);
            }
        }
        out
    }

    fn decode(&mut self, out: &mut Vec<BurstEvent>, losses: &mut Tally) -> Option<(usize, bool)> {
        let burst = self.gate.burst();
        let mut framed = false;
        for (index, (packetizer, demods)) in self
            .packetizers
            .iter_mut()
            .zip(&mut self.demods)
            .enumerate()
        {
            let rate = demods.bit_rate;
            for coherent in [false, true] {
                let bits = demods.demod(burst, coherent);
                framed |= find_uw(bits).is_some();
                let result = packetizer.process(bits);
                *losses += packetizer.take_lost();
                if let Some(result) = result {
                    out.extend(events(result, rate));
                    return Some((index, coherent));
                }
            }
        }
        if framed {
            losses.reject(1);
        }
        None
    }
}

fn events(result: BurstResult, bit_rate: u32) -> impl Iterator<Item = BurstEvent> {
    let channel = if result.is_t {
        BurstChannel::T
    } else {
        BurstChannel::R
    };
    let fec_corrected = result.fec_corrected;
    let event = move |user, su_event| BurstEvent {
        user,
        acars: None,
        su_event,
        bit_rate,
        channel,
        fec_corrected,
    };
    let users: Vec<BurstEvent> = result
        .users
        .into_iter()
        .map(|user| event(Some(user), None))
        .collect();
    users.into_iter().chain(
        result
            .su_events
            .into_iter()
            .map(move |su_event| event(None, Some(su_event))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inmarsat_aero::{
        frame::interleave,
        modulate::modulate,
        su::build_isu_chain,
        tests::{acars_halves, acars_user, assert_joined},
    };
    use sdrmm_decoder_test_support::{add_awgn, awgn};

    fn burst_bits(decoded_bytes: &[u8]) -> Vec<u8> {
        let mut bits: Vec<u8> = decoded_bytes
            .iter()
            .flat_map(|&byte| (0..8).map(move |index| (byte >> index) & 1))
            .collect();
        Scrambler::new().apply(&mut bits);
        let coded = SoftViterbi::k7().encode(&bits);
        let mut out: Vec<u8> = (0..74).map(|index| (index % 2) as u8).collect();
        out.extend((0..32).rev().map(|index| ((UW >> index) & 1) as u8));
        interleave(&coded[..SECTION1_CODED], 5, &mut out);
        let mut offset = SECTION1_CODED;
        while offset + GROUP_CODED <= coded.len() {
            interleave(&coded[offset..offset + GROUP_CODED], 3, &mut out);
            offset += GROUP_CODED;
        }
        out
    }

    fn burst_iq(
        bits: &[u8],
        rate: f64,
        cfo: f64,
        lead: usize,
        tone_bits: f64,
    ) -> Vec<Complex<f32>> {
        let mut iq = vec![Complex::new(0.0, 0.0); lead];
        let mut phase = 0.0f64;
        for _ in 0..(tone_bits * CHANNEL_RATE / rate) as usize {
            phase += std::f64::consts::TAU * cfo / CHANNEL_RATE;
            iq.push(Complex::from_polar(0.5, phase as f32));
        }
        iq.extend(modulate(bits, rate, CHANNEL_RATE, cfo, 0.5));
        iq.extend(vec![Complex::new(0.0, 0.0); 3000]);
        iq
    }

    fn t_burst_bytes() -> Vec<u8> {
        t_burst_carrying(&acars_user())
    }

    fn t_burst_carrying(user: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0xA1, 0xB2, 0xC3, 0x44];
        bytes.extend(crc16_x25(&bytes).to_le_bytes());
        for unit in build_isu_chain(0xA1B2C3, 0x44, 1, 7, user) {
            bytes.extend(unit);
        }
        while bytes.len() < 20 || !(bytes.len() - 20).is_multiple_of(12) {
            bytes.push(0);
        }
        bytes
    }

    fn decode(iq: &[Complex<f32>], decoder: &mut AeroBurstDecoder) -> Vec<BurstEvent> {
        decode_counting(iq, decoder, &mut Tally::default())
    }

    fn decode_counting(
        iq: &[Complex<f32>],
        decoder: &mut AeroBurstDecoder,
        losses: &mut Tally,
    ) -> Vec<BurstEvent> {
        iq.chunks(4096)
            .flat_map(|chunk| decoder.process(chunk, losses))
            .collect()
    }

    #[test]
    fn reusing_the_demodulators_matches_a_fresh_pass_per_burst() {
        let bytes = t_burst_bytes();
        let bursts: Vec<Vec<Complex<f32>>> = [180.0f64, -120.0, 60.0]
            .iter()
            .map(|&cfo| burst_iq(&burst_bits(&bytes), 1200.0, cfo, 2000, 126.0))
            .collect();
        let mut reused = RateDemods::new(1200);
        for burst in &bursts {
            for coherent in [false, true] {
                let mut fresh = RateDemods::new(1200);
                let want = fresh.demod(burst, coherent).to_vec();
                assert!(!want.is_empty());
                assert_eq!(reused.demod(burst, coherent), want.as_slice());
            }
        }
    }

    #[test]
    fn decodes_t_burst_with_acars() {
        let mut iq = burst_iq(&burst_bits(&t_burst_bytes()), 1200.0, 180.0, 2000, 126.0);
        add_awgn(&mut iq, 0.01, 0xfeed_f00d_dead_c0de);
        let events = decode(&iq, &mut AeroBurstDecoder::new());
        let event = events
            .iter()
            .find(|event| event.user.is_some())
            .expect("user data from T burst");
        assert_eq!(event.bit_rate, 1200);
        assert_eq!(event.channel, BurstChannel::T);
        let block = event
            .user
            .as_ref()
            .and_then(|user| su::parse_acars(&user.data))
            .expect("ACARS");
        assert!(block.crc_ok);
        assert_eq!(block.core.tail.as_deref(), Some("VT-ANB"));
    }

    fn channel(
        channel: crate::inmarsat_aero::AeroChannel,
    ) -> crate::inmarsat_aero::InmarsatAeroChannel {
        use sdrmm_decoder::{ChannelCtx, NativeChannel};
        crate::inmarsat_aero::InmarsatAeroChannel::new(
            ChannelCtx::at(crate::inmarsat_aero::decoder::INPUT_RATE),
            sdrmm_decoder_test_support::settings(
                sdrmm_wire::ChannelParams::new(
                    "inmarsat_aero",
                    &crate::inmarsat_aero::InmarsatAeroParams { channel },
                )
                .expect("inmarsat_aero settings"),
            ),
        )
        .expect("aero channel")
    }

    #[test]
    fn the_scope_sees_two_tight_msk_levels_from_a_t_burst() {
        let iq = burst_iq(&burst_bits(&t_burst_bytes()), 1200.0, 180.0, 2000, 126.0);
        let mut padded = sdrmm_modem::synth::resample(
            &iq,
            CHANNEL_RATE,
            crate::inmarsat_aero::decoder::INPUT_RATE,
        );
        padded.extend(std::iter::repeat_n(Complex::new(0.0, 0.0), 48_000));
        let mut channel = channel(crate::inmarsat_aero::AeroChannel::Burst);
        let mut out = sdrmm_decoder::ChannelOutputs::default();
        out.symbols.set_wanted(true);
        for block in padded.chunks(4_096) {
            sdrmm_decoder::Channel::process(&mut channel, block, &mut out);
        }
        let tap = &out.symbols;
        assert_eq!(tap.plane, Some(sdrmm_wire::SymbolPlane::Level));
        assert_eq!(tap.reference.len(), 2);
        assert!(tap.symbols.len() >= 300, "{} values", tap.symbols.len());
        assert_eq!(tap.symbol_rate, 1_200.0);
        assert!(tap.evm < 0.3, "EVM {}", tap.evm);
    }

    #[test]
    fn the_burst_setting_decodes_t_bursts_through_the_channel() {
        let mut iq = burst_iq(&burst_bits(&t_burst_bytes()), 1200.0, 180.0, 2000, 126.0);
        add_awgn(&mut iq, 0.01, 0xfeed_f00d_dead_c0de);
        let wide = sdrmm_modem::synth::resample(
            &iq,
            CHANNEL_RATE,
            crate::inmarsat_aero::decoder::INPUT_RATE,
        );
        let mut padded = wide;
        padded.extend(std::iter::repeat_n(Complex::new(0.0, 0.0), 48_000));
        let bursts = sdrmm_decoder_test_support::run_events(
            &mut channel(crate::inmarsat_aero::AeroChannel::Burst),
            &padded,
        );
        let acars = bursts
            .iter()
            .filter_map(|event| sdrmm_decoder::link::read(event, "inmarsat_aero"))
            .find(|message| message.message_type == "acars")
            .expect("ACARS from the T burst");
        assert!(acars.crc_ok);
        assert_eq!(acars.station.as_deref(), Some("VT-ANB"));
        let forward = sdrmm_decoder_test_support::run_events(
            &mut channel(crate::inmarsat_aero::AeroChannel::P),
            &padded,
        );
        assert!(
            forward.is_empty(),
            "the P channel must not read bursts: {forward:?}"
        );
    }

    #[test]
    fn an_acars_message_over_two_t_bursts_is_joined() {
        let mut iq = Vec::new();
        for user in acars_halves() {
            iq.extend(sdrmm_modem::synth::resample(
                &burst_iq(
                    &burst_bits(&t_burst_carrying(&user)),
                    1200.0,
                    180.0,
                    2000,
                    126.0,
                ),
                CHANNEL_RATE,
                crate::inmarsat_aero::decoder::INPUT_RATE,
            ));
            iq.extend(std::iter::repeat_n(Complex::new(0.0, 0.0), 48_000));
        }
        let events = sdrmm_decoder_test_support::run_events(
            &mut channel(crate::inmarsat_aero::AeroChannel::Burst),
            &iq,
        );
        assert_joined(
            events
                .iter()
                .filter_map(|event| sdrmm_decoder::link::read(event, "inmarsat_aero")),
        );
    }

    #[test]
    fn a_burst_failing_every_crc_counts_as_rejected() {
        let mut bytes = t_burst_bytes();
        bytes[4] ^= 0xFF;
        let iq = burst_iq(&burst_bits(&bytes), 1200.0, 180.0, 2000, 126.0);
        let mut losses = Tally::default();
        assert!(decode_counting(&iq, &mut AeroBurstDecoder::new(), &mut losses).is_empty());
        assert_eq!(losses.rejected(), 1);
    }

    fn burst_lengths(gate: &mut BurstGate, input: &[Complex<f32>]) -> Vec<usize> {
        let mut lengths = Vec::new();
        for &sample in input {
            if gate.push(sample) {
                lengths.push(gate.burst().len());
            }
        }
        lengths
    }

    #[test]
    fn the_gate_learns_steady_noise_and_stays_shut_on_it() {
        let mut gate = BurstGate::new(10_000);
        let noise = awgn(60_000, 0.01, 0x5eed);
        assert_eq!(burst_lengths(&mut gate, &noise).len(), 1);
        let mut tail = vec![Complex::new(0.5, 0.0); 2_400];
        tail.extend(vec![Complex::new(0.0, 0.0); 2_000]);
        add_awgn(&mut tail, 0.01, 0xf00d);
        let bursts = burst_lengths(&mut gate, &tail);
        assert_eq!(bursts.len(), 1);
        assert!(bursts[0] < 4_000, "{}", bursts[0]);
    }

    #[test]
    fn every_burst_lands_in_the_buffer_the_gate_reserved() {
        let mut gate = BurstGate::new(10_000);
        let buffer = gate.burst().as_ptr();
        let mut iq = vec![Complex::new(0.0, 0.0); 2_000];
        for _ in 0..3 {
            iq.extend(vec![Complex::new(0.5, 0.0); 5_000]);
            iq.extend(vec![Complex::new(0.0, 0.0); 2_000]);
        }
        let bursts = burst_lengths(&mut gate, &iq);
        assert_eq!(bursts.len(), 3, "{bursts:?}");
        assert!(
            bursts.iter().all(|length| (5_000..6_000).contains(length)),
            "{bursts:?}"
        );
        assert_eq!(gate.burst().as_ptr(), buffer);
    }

    #[test]
    fn the_packetizer_decodes_every_attempt_in_the_same_buffers() {
        let iq = burst_iq(&burst_bits(&t_burst_bytes()), 1200.0, 180.0, 2000, 126.0);
        let mut gate = BurstGate::new(MAX_BURST_SECONDS * CHANNEL_RATE as usize);
        let burst = iq
            .iter()
            .find_map(|&sample| gate.push(sample).then(|| gate.burst().to_vec()))
            .expect("the gate closes on the burst");
        let mut demods = RateDemods::new(1200);
        let bits = [false, true]
            .into_iter()
            .map(|coherent| demods.demod(&burst, coherent).to_vec())
            .find(|bits| BurstPacketizer::new().process(bits).is_some())
            .expect("a demodulator frames the burst");
        let mut packetizer = BurstPacketizer::new();
        let first = packetizer.process(&bits).map(|result| result.fec_corrected);
        assert!(first.is_some());
        let buffers = (
            packetizer.coded.as_ptr(),
            packetizer.deleaved.as_ptr(),
            packetizer.decoded.as_ptr(),
            packetizer.recoded.as_ptr(),
            packetizer.bytes.as_ptr(),
        );
        let again = packetizer.process(&bits).map(|result| result.fec_corrected);
        assert_eq!(again, first);
        assert_eq!(
            (
                packetizer.coded.as_ptr(),
                packetizer.deleaved.as_ptr(),
                packetizer.decoded.as_ptr(),
                packetizer.recoded.as_ptr(),
                packetizer.bytes.as_ptr(),
            ),
            buffers
        );
    }

    #[test]
    fn decodes_r_burst() {
        let payload: Vec<u8> = (0..25).map(|index| index as u8 ^ 0x33).collect();
        let units = build_r_sus(0x123456, 0x07, 2, 3, &payload);
        assert_eq!(units.len(), 3);
        let mut decoder = AeroBurstDecoder::new();
        let mut events = Vec::new();
        for unit in &units {
            let mut bytes = unit.clone();
            bytes.resize(20, 0);
            let iq = burst_iq(&burst_bits(&bytes), 600.0, -90.0, 1500, 150.0);
            events.extend(decode(&iq, &mut decoder));
        }
        assert_eq!(events.len(), 1);
        let user = events[0].user.as_ref().expect("user");
        assert_eq!(user.data, payload);
        assert_eq!(user.aes_id, "123456");
        assert_eq!(events[0].bit_rate, 600);
        assert_eq!(events[0].channel, BurstChannel::R);
    }

    #[test]
    fn decodes_r_control_su() {
        let mut unit = vec![0u8; R_SU_LEN];
        unit[2] = 0x30;
        let crc = crc16_x25(&unit[..17]);
        unit[17..].copy_from_slice(&crc.to_le_bytes());
        unit.push(0);
        let iq = burst_iq(&burst_bits(&unit), 600.0, -90.0, 1500, 150.0);
        let events = decode(&iq, &mut AeroBurstDecoder::new());
        let event = events
            .iter()
            .find(|event| {
                event
                    .su_event
                    .as_ref()
                    .is_some_and(|value| value["su_type"] == "r-call-progress")
            })
            .expect("R control event");
        assert_eq!(event.bit_rate, 600);
        assert_eq!(event.channel, BurstChannel::R);
    }

    #[test]
    fn matches_xng_on_a_t_burst() {
        let mut iq = burst_iq(&burst_bits(&t_burst_bytes()), 1200.0, 180.0, 2000, 126.0);
        add_awgn(&mut iq, 0.01, 0xfeed_f00d_dead_c0de);
        let ours: Vec<(Vec<u8>, Option<u32>)> = decode(&iq, &mut AeroBurstDecoder::new())
            .into_iter()
            .filter_map(|event| {
                let fec = event.fec_corrected;
                event.user.map(|user| (user.data, Some(fec)))
            })
            .collect();
        let mut reference = xng_mode_aero::AeroBurstDecoder::new(CHANNEL_RATE, 0.0).expect("xng");
        let theirs: Vec<(Vec<u8>, Option<u32>)> = iq
            .chunks(4096)
            .flat_map(|chunk| reference.process(chunk))
            .filter(|event| event.su_event.is_none())
            .map(|event| (event.user.data, event.fec_corrected))
            .collect();
        assert!(!ours.is_empty());
        assert_eq!(ours, theirs);
    }
}
