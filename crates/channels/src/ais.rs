use sdrmm_decoder::registry::Native;
use sdrmm_wire::FilterSpec;
use sdrmm_wire::{Control, KindSpec, SettingField};
use sdrmm_wire::{HzRange, Modulation, SignalSignature};
mod model;
#[cfg(any(test, feature = "synth"))]
pub mod synth;
pub use model::*;
use std::sync::LazyLock;

use std::f64::consts::TAU;

use num_complex::Complex;
use sdrmm_dsp::bits_be;
use sdrmm_modem::cpm::Mapping;
use sdrmm_wire::{ChannelDescriptor, ChannelSettings, DecoderEvent, DecoderFamily, EventKind};

use sdrmm_decoder::{
    Channel, ChannelCtx, ChannelError, ChannelOutputs, NativeChannel, check_input_rate,
};

mod burst;

use burst::{BurstReceiver, Decoded};

const CHANNEL_TAPS: usize = 129;

const BT: f64 = 0.4;
const BAUD: f64 = 9_600.0;

const MIN_FRAME_BYTES: usize = 13;
const MAX_FRAME_BYTES: usize = 128;

const SOG_UNAVAILABLE: u64 = 1_023;
const COG_INVALID: u64 = 3_600;
const HEADING_UNAVAILABLE: u16 = 511;
const COORD_UNITS_PER_DEGREE: f64 = 600_000.0;
/// Type 27 long-range broadcasts give positions in tenths of a minute.
const LONG_RANGE_UNITS_PER_DEGREE: f64 = 600.0;
const LONG_RANGE_SOG_UNAVAILABLE: u64 = 63;
const LONG_RANGE_COG_UNAVAILABLE: u64 = 511;
/// Where an aid-to-navigation report's name extension starts.
const AID_NAME_EXTENSION_AT: usize = 272;
const AID_NAME_EXTENSION_CHARS: usize = 14;

const MAX_PAYLOAD_CHARS: usize = 60;

static DESCRIPTOR: LazyLock<ChannelDescriptor> = LazyLock::new(|| ChannelDescriptor {
    type_id: "ais".to_owned(),
    name: "AIS".to_owned(),
    summary: "Ship positions and names".to_owned(),
    family: DecoderFamily::MARINE,
    verification: sdrmm_wire::Verification::OnAir,
    bandwidth_hz: 25_000.0,
    input_rate_hz: 48_000.0,
    has_audio: false,
    emits: vec![EventKind::named("ais")],
    ..ChannelDescriptor::default()
});

pub struct AisChannelRx {
    letter: char,
    seq: u8,
    burst: BurstReceiver,
    decoded: Vec<Decoded>,
    mapping: Mapping,
}

impl AisChannelRx {
    fn tap(&self, out: &mut ChannelOutputs) {
        let soft = self.burst.soft();
        if soft.is_empty() {
            return;
        }
        let offset_hz = f64::from(self.burst.step().arg()) * DESCRIPTOR.input_rate_hz / TAU;
        out.symbols
            .levels(soft, &[], &self.mapping, BAUD, offset_hz);
    }
}

fn params(settings: &ChannelSettings) -> Result<AisParams, ChannelError> {
    sdrmm_decoder::settings_of::<AisParams>(settings)
}

pub(crate) fn occupied_band() -> (f64, f64) {
    let half = DESCRIPTOR.bandwidth_hz / 2.0;
    (-half, half)
}

pub(crate) fn channel_filter() -> FilterSpec {
    let (_, half) = occupied_band();
    FilterSpec::lowpass(CHANNEL_TAPS, half)
}

impl NativeChannel for AisChannelRx {
    fn descriptor() -> &'static ChannelDescriptor {
        &DESCRIPTOR
    }
    fn new(ctx: ChannelCtx, settings: ChannelSettings) -> Result<Self, ChannelError> {
        check_input_rate(ctx, &DESCRIPTOR)?;
        let p = params(&settings)?;
        Ok(Self {
            letter: p.ais_channel.letter(),
            seq: 0,
            burst: BurstReceiver::new(),
            decoded: Vec::new(),
            mapping: Mapping::natural(2),
        })
    }
}

impl Channel for AisChannelRx {
    fn apply(
        &mut self,
        settings: ChannelSettings,
        _out: &mut ChannelOutputs,
    ) -> Result<(), ChannelError> {
        let p = params(&settings)?;
        self.letter = p.ais_channel.letter();
        Ok(())
    }

    fn process(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs) {
        self.decoded.clear();
        self.burst.set_tapping(out.symbols.wanted());
        self.burst.process(iq, &mut self.decoded);
        out.book(&mut self.burst.lost);
        self.tap(out);
        for decoded in &self.decoded {
            let Some((payload, _fcs)) = decoded.frame.split_last_chunk::<2>() else {
                continue;
            };
            let bits = payload.len() * 8;
            let fill = (6 - bits % 6) % 6;
            let nmea = sentences(&armour(payload, bits), fill, self.letter, &mut self.seq);
            if let Some(message) = decode(payload, bits, self.letter, nmea) {
                out.events.push(DecoderEvent::of(&message));
            }
        }
    }
}

struct PositionLayout {
    sog: usize,
    lon: usize,
    lat: usize,
    cog: usize,
    heading: usize,
}

const CLASS_A_POSITION: PositionLayout = PositionLayout {
    sog: 50,
    lon: 61,
    lat: 89,
    cog: 116,
    heading: 128,
};

const CLASS_B_POSITION: PositionLayout = PositionLayout {
    sog: 46,
    lon: 57,
    lat: 85,
    cog: 112,
    heading: 124,
};

const HEADER_BITS: usize = 38;

fn decode(msg: &[u8], bits: usize, letter: char, nmea: String) -> Option<AisMessage> {
    if bits < HEADER_BITS {
        return None;
    }
    let mut out = AisMessage {
        mmsi: bits_be(msg, 8, 30) as u32,
        msg_type: bits_be(msg, 0, 6) as u8,
        ais_channel: letter,
        nmea,
        ..AisMessage::default()
    };
    match out.msg_type {
        1..=3 if bits >= 168 => {
            out.nav_status = Some(bits_be(msg, 38, 4) as u8);
            read_position(msg, &CLASS_A_POSITION, &mut out);
        }
        4 | 11 if bits >= 168 => read_lat_lon(msg, 79, 107, &mut out),
        9 if bits >= 168 => read_sar_position(msg, &mut out),
        18 if bits >= 168 => read_position(msg, &CLASS_B_POSITION, &mut out),
        19 if bits >= 312 => {
            read_position(msg, &CLASS_B_POSITION, &mut out);
            out.name = text(msg, 143, 20);
        }
        21 if bits >= AID_NAME_EXTENSION_AT => {
            out.name = aid_name(msg, bits);
            read_lat_lon(msg, 164, 192, &mut out);
        }
        27 if bits >= 96 => read_long_range(msg, &mut out),
        5 if bits >= 424 => {
            out.call_sign = text(msg, 70, 7);
            out.name = text(msg, 112, 20);
            out.destination = text(msg, 302, 20);
        }
        24 if bits >= 160 => {
            if bits_be(msg, 38, 2) == 0 {
                out.name = text(msg, 40, 20);
            } else {
                out.call_sign = text(msg, 90, 7);
            }
        }
        _ => {}
    }
    Some(out)
}

fn read_position(msg: &[u8], layout: &PositionLayout, out: &mut AisMessage) {
    let sog = bits_be(msg, layout.sog, 10);
    out.sog_kt = (sog != SOG_UNAVAILABLE).then(|| sog as f64 / 10.0);
    read_lat_lon(msg, layout.lon, layout.lat, out);
    read_cog(msg, layout.cog, out);
    let heading = bits_be(msg, layout.heading, 9) as u16;
    out.heading_deg = (heading != HEADING_UNAVAILABLE).then_some(heading);
}

fn read_lat_lon(msg: &[u8], lon: usize, lat: usize, out: &mut AisMessage) {
    out.lon = coord(signed(msg, lon, 28), COORD_UNITS_PER_DEGREE, 180.0);
    out.lat = coord(signed(msg, lat, 27), COORD_UNITS_PER_DEGREE, 90.0);
}

fn read_cog(msg: &[u8], at: usize, out: &mut AisMessage) {
    let cog = bits_be(msg, at, 12);
    out.cog_deg = (cog < COG_INVALID).then(|| cog as f64 / 10.0);
}

/// A type 9 search and rescue aircraft report: the Class A layout with speed in whole knots.
fn read_sar_position(msg: &[u8], out: &mut AisMessage) {
    let sog = bits_be(msg, CLASS_A_POSITION.sog, 10);
    out.sog_kt = (sog != SOG_UNAVAILABLE).then_some(sog as f64);
    read_lat_lon(msg, CLASS_A_POSITION.lon, CLASS_A_POSITION.lat, out);
    read_cog(msg, CLASS_A_POSITION.cog, out);
}

fn read_long_range(msg: &[u8], out: &mut AisMessage) {
    out.lon = coord(signed(msg, 44, 18), LONG_RANGE_UNITS_PER_DEGREE, 180.0);
    out.lat = coord(signed(msg, 62, 17), LONG_RANGE_UNITS_PER_DEGREE, 90.0);
    let sog = bits_be(msg, 79, 6);
    out.sog_kt = (sog != LONG_RANGE_SOG_UNAVAILABLE).then_some(sog as f64);
    let cog = bits_be(msg, 85, 9);
    out.cog_deg = (cog != LONG_RANGE_COG_UNAVAILABLE).then_some(cog as f64);
}

/// An aid to navigation's name with the extension that follows the fixed fields.
fn aid_name(msg: &[u8], bits: usize) -> Option<String> {
    let chars = ((bits - AID_NAME_EXTENSION_AT) / 6).min(AID_NAME_EXTENSION_CHARS);
    match (text(msg, 43, 20), text(msg, AID_NAME_EXTENSION_AT, chars)) {
        (Some(name), Some(extension)) => Some(name + &extension),
        (name, None) => name,
        (None, extension) => extension,
    }
}

fn signed(msg: &[u8], offset: usize, len: usize) -> i64 {
    let raw = bits_be(msg, offset, len);
    if raw >> (len - 1) & 1 == 1 {
        raw as i64 - (1i64 << len)
    } else {
        raw as i64
    }
}

fn coord(raw: i64, units_per_degree: f64, limit_deg: f64) -> Option<f64> {
    let deg = raw as f64 / units_per_degree;
    (deg.abs() <= limit_deg).then_some(deg)
}

fn text(msg: &[u8], offset: usize, chars: usize) -> Option<String> {
    let mut s = String::with_capacity(chars);
    for i in 0..chars {
        let v = bits_be(msg, offset + i * 6, 6) as u8;
        s.push(char::from(if v < 32 { v + 64 } else { v }));
    }
    let trimmed = s.trim_end_matches(['@', ' ']);
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn armour(msg: &[u8], bits: usize) -> String {
    (0..bits.div_ceil(6))
        .map(|group| {
            let offset = group * 6;
            let take = 6.min(bits - offset);
            let value = (bits_be(msg, offset, take) << (6 - take)) as u8;
            let c = value + 48;
            char::from(if c > 87 { c + 8 } else { c })
        })
        .collect()
}

fn sentences(payload: &str, fill: usize, letter: char, seq: &mut u8) -> String {
    let chunks: Vec<&[u8]> = payload.as_bytes().chunks(MAX_PAYLOAD_CHARS).collect();
    let total = chunks.len();
    let id = if total > 1 {
        let id = *seq;
        *seq = (*seq + 1) % 10;
        id.to_string()
    } else {
        String::new()
    };

    let mut out = String::new();
    for (i, chunk) in chunks.iter().enumerate() {
        let text: String = chunk.iter().copied().map(char::from).collect();
        let pad = if i + 1 == total { fill } else { 0 };
        let body = format!("AIVDM,{total},{},{id},{letter},{text},{pad}", i + 1);
        let checksum = body.bytes().fold(0u8, |acc, b| acc ^ b);
        if i > 0 {
            out.push('\n');
        }
        out.push_str(&format!("!{body}*{checksum:02X}"));
    }
    out
}

const AIS_CHANNELS: &[HzRange] = &[
    HzRange::spot_khz(161_975.0, 12.5),
    HzRange::spot_khz(162_025.0, 12.5),
];

fn ais_signatures() -> Vec<SignalSignature> {
    vec![
        SignalSignature::new(
            "AIS",
            &[Modulation::Fsk2],
            HzRange::new(12_000.0, 30_000.0),
            "9600 baud GMSK in a 25 kHz maritime channel",
        )
        .symbol_rate(HzRange::about(9_600.0, 0.05))
        .deviation(HzRange::new(1_800.0, 3_200.0))
        .on(AIS_CHANNELS),
    ]
}

fn ais_trial() -> sdrmm_wire::SignalTrial {
    sdrmm_wire::SignalTrial::proven_by(EventKind::named("ais"))
}

pub(crate) fn ais_decoder() -> Native<AisParams> {
    let decoder = Native::new::<AisChannelRx>(|_| occupied_band())
        .filter(|_| Ok(channel_filter()))
        .home(161_975_000.0)
        .signatures(ais_signatures)
        .trial(ais_trial)
        .form(ais_form)
        .kinds(ais_kinds);
    cfg_select! {
        any(test, feature = "synth") => decoder.synth(synth::SIGNALS).recipes(synth::RECIPES),
        _ => decoder,
    }
}

pub(crate) fn ais_form() -> Vec<SettingField> {
    vec![
        SettingField::new("ais_channel", "Channel", Control::choice::<AisChannel>())
            .title("AIS channel"),
    ]
}

fn ais_kinds() -> Vec<KindSpec> {
    vec![crate::ais::ais_kind()]
}

#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
mod tests {
    use sdrmm_dsp::{Decimator, design_lowpass};
    use sdrmm_wire::ChannelParams;

    use super::*;
    use crate::synth::ais::{
        PositionReport, burst, class_b_payload, corrupted_burst, position_payload,
        static_data_payloads, static_payload,
    };
    use sdrmm_decoder_test_support::settings;
    use sdrmm_modem::synth::{add_noise, shift, silence};

    const RATE: f64 = 48_000.0;

    fn ais_settings(channel: AisChannel) -> ChannelSettings {
        settings(
            ChannelParams::new(
                "ais",
                &AisParams {
                    ais_channel: channel,
                },
            )
            .expect("ais settings"),
        )
    }

    fn channel(ais_channel: AisChannel) -> AisChannelRx {
        AisChannelRx::new(ChannelCtx { input_rate: RATE }, ais_settings(ais_channel)).unwrap()
    }

    fn report() -> PositionReport {
        PositionReport {
            mmsi: 244_670_316,
            lat: 52.372_5,
            lon: 4.893_2,
            sog_kt: 12.4,
            cog_deg: 187.3,
            heading_deg: 188,
            nav_status: 3,
        }
    }

    fn run_blocks(
        chan: &mut impl Channel,
        iq: &[Complex<f32>],
        sizes: &[usize],
    ) -> Vec<AisMessage> {
        let mut out = ChannelOutputs::default();
        let mut msgs = Vec::new();
        let mut pos = 0;
        for len in sizes.iter().cycle() {
            if pos >= iq.len() {
                break;
            }
            let end = (pos + len).min(iq.len());
            out.reset();
            chan.process(&iq[pos..end], &mut out);
            assert!(out.audio_pcm.is_empty(), "ais must not produce audio");
            for event in out.events.drain(..) {
                msgs.push(
                    event
                        .read::<AisMessage>()
                        .unwrap_or_else(|| panic!("unexpected event {event:?}")),
                );
            }
            pos = end;
        }
        msgs
    }

    fn run(iq: &[Complex<f32>]) -> Vec<AisMessage> {
        run_blocks(
            &mut channel(AisChannel::A),
            iq,
            &[997, 1, 4_096, 65, 2_048, 7, 1_024],
        )
    }

    const LEAD_IN: usize = 2_400;

    const FLOOR: f32 = 0.01;

    fn framed(burst_iq: Vec<Complex<f32>>) -> Vec<Complex<f32>> {
        let mut iq = silence(LEAD_IN);
        iq.extend(burst_iq);
        iq.extend(silence(480));
        add_noise(&mut iq, 0x1157, FLOOR);
        iq
    }

    fn raw(payload: &[bool]) -> Vec<Complex<f32>> {
        framed(burst(payload, RATE))
    }

    fn select(iq: &[Complex<f32>]) -> Vec<Complex<f32>> {
        let mut filter = sdrmm_decoder::channel_filter(
            &ChannelParams::new("ais", &AisParams::default()).expect("ais settings"),
        )
        .unwrap();
        let mut out = Vec::new();
        filter.process(iq, &mut out);
        out
    }

    fn transmission(payload: &[bool]) -> Vec<Complex<f32>> {
        select(&raw(payload))
    }

    fn only(msgs: Vec<AisMessage>) -> AisMessage {
        assert_eq!(msgs.len(), 1, "expected exactly one message: {msgs:?}");
        msgs.into_iter().next().unwrap()
    }

    #[test]
    fn acquires_from_every_burst_phase_at_every_dial_error() {
        for offset_hz in [0.0, -400.0, 400.0, -1_200.0, 1_200.0] {
            for phase in 0..5usize {
                let mut iq = silence(LEAD_IN + phase);
                iq.extend(burst(&position_payload(&report()), RATE));
                iq.extend(silence(480));
                add_noise(&mut iq, 0x1157, FLOOR);
                shift(&mut iq, offset_hz, RATE);
                let msgs = run_blocks(&mut channel(AisChannel::A), &select(&iq), &[997]);
                assert_eq!(
                    msgs.len(),
                    1,
                    "no decode at burst phase {phase}/5, {offset_hz:+.0} Hz"
                );
                assert_eq!(
                    msgs[0].mmsi, 244_670_316,
                    "phase {phase}, {offset_hz:+.0} Hz"
                );
            }
        }
    }

    fn weak(offset_hz: f64, noise: f32, seed: u32) -> Vec<Complex<f32>> {
        let mut iq = silence(LEAD_IN);
        iq.extend(burst(&position_payload(&report()), RATE));
        iq.extend(silence(RATE as usize / 4));
        add_noise(&mut iq, seed, noise);
        shift(&mut iq, offset_hz, RATE);
        select(&iq)
    }

    #[test]
    fn the_scope_reads_a_clean_burst_as_two_tight_levels() {
        let mut iq = silence(LEAD_IN);
        iq.extend(burst(&position_payload(&report()), RATE));
        iq.extend(silence(480));
        shift(&mut iq, 300.0, RATE);
        let mut chan = channel(AisChannel::A);
        let mut out = ChannelOutputs::default();
        out.symbols.set_wanted(true);
        chan.process(&select(&iq), &mut out);
        let tap = &out.symbols;
        assert_eq!(out.events.len(), 1);
        assert_eq!(tap.plane, Some(sdrmm_wire::SymbolPlane::Level));
        assert_eq!(tap.reference.len(), 2);
        assert!(tap.symbols.len() > 160, "{} levels", tap.symbols.len());
        assert_eq!(tap.symbol_rate, BAUD);
        assert!(tap.evm < 0.1, "EVM {}", tap.evm);
        assert!(
            (tap.freq_error_hz - 300.0).abs() < 30.0,
            "{} Hz",
            tap.freq_error_hz
        );
    }

    #[test]
    fn weak_bursts_below_the_discriminator_threshold_decode() {
        for (offset_hz, seed) in [(0.0, 0x51), (-900.0, 0x52), (650.0, 0x53)] {
            let iq = weak(offset_hz, 1.1, seed);
            let msgs = run(&iq);
            assert_eq!(only(msgs).mmsi, 244_670_316, "{offset_hz:+.0} Hz");
        }
    }

    #[test]
    fn noise_alone_decodes_nothing() {
        let mut iq = silence(RATE as usize * 60);
        add_noise(&mut iq, 0xA15, 0.3);
        assert!(run(&select(&iq)).is_empty());
    }

    #[test]
    fn decodes_a_type_1_position_report() {
        let m = only(run(&transmission(&position_payload(&report()))));
        assert_eq!(m.msg_type, 1);
        assert_eq!(m.mmsi, 244_670_316);
        assert_eq!(m.ais_channel, 'A');
        assert_eq!(m.nav_status, Some(3));
        assert_eq!(m.sog_kt, Some(12.4));
        assert_eq!(m.cog_deg, Some(187.3));
        assert_eq!(m.heading_deg, Some(188));
        assert!((m.lat.unwrap() - 52.372_5).abs() < 1e-4, "lat {:?}", m.lat);
        assert!((m.lon.unwrap() - 4.893_2).abs() < 1e-4, "lon {:?}", m.lon);
    }

    #[test]
    fn decodes_a_type_18_class_b_report() {
        let m = only(run(&transmission(&class_b_payload(&report()))));
        assert_eq!(m.msg_type, 18);
        assert_eq!(m.mmsi, 244_670_316);
        assert_eq!(m.sog_kt, Some(12.4));
        assert_eq!(m.cog_deg, Some(187.3));
        assert_eq!(m.heading_deg, Some(188));
        assert!((m.lat.unwrap() - 52.372_5).abs() < 1e-4, "lat {:?}", m.lat);
        assert!((m.lon.unwrap() - 4.893_2).abs() < 1e-4, "lon {:?}", m.lon);
        assert_eq!(m.nav_status, None);
    }

    #[test]
    fn decodes_a_type_5_static_report_with_the_padding_trimmed() {
        let payload = static_payload(244_670_316, "NAUTICA", "PBRT", "ROTTERDAM");
        let m = only(run(&transmission(&payload)));
        assert_eq!(m.msg_type, 5);
        assert_eq!(m.mmsi, 244_670_316);
        assert_eq!(m.name.as_deref(), Some("NAUTICA"));
        assert_eq!(m.call_sign.as_deref(), Some("PBRT"));
        assert_eq!(m.destination.as_deref(), Some("ROTTERDAM"));
    }

    #[test]
    fn decodes_both_parts_of_a_type_24_static_data_report() {
        let (part_a, part_b) = static_data_payloads(244_670_316, "SEA WOLF", "PBRT");
        let mut iq = raw(&part_a);
        iq.extend(raw(&part_b));
        let msgs = run(&select(&iq));
        assert_eq!(msgs.len(), 2, "{msgs:?}");
        assert_eq!(msgs[0].msg_type, 24);
        assert_eq!(msgs[0].name.as_deref(), Some("SEA WOLF"));
        assert_eq!(msgs[0].call_sign, None);
        assert_eq!(msgs[1].call_sign.as_deref(), Some("PBRT"));
        assert_eq!(msgs[1].name, None);
    }

    #[test]
    fn an_undecoded_message_type_still_reports_its_sender_and_sentence() {
        let mut payload = position_payload(&report());
        payload[..6].copy_from_slice(&[false, false, false, true, true, false]);
        let m = only(run(&transmission(&payload)));
        assert_eq!(m.msg_type, 6);
        assert_eq!(m.mmsi, 244_670_316);
        assert_eq!(
            (m.lat, m.lon, m.sog_kt, m.nav_status),
            (None, None, None, None)
        );
        assert!(checksum_ok(&m.nmea), "{}", m.nmea);
    }

    #[test]
    fn unavailable_sentinels_decode_to_none() {
        let m = only(run(&transmission(&position_payload(&PositionReport {
            mmsi: 1,
            lat: 91.0,
            lon: 181.0,
            sog_kt: 102.3,
            cog_deg: 360.0,
            heading_deg: 511,
            nav_status: 15,
        }))));
        assert_eq!(m.lat, None);
        assert_eq!(m.lon, None);
        assert_eq!(m.sog_kt, None);
        assert_eq!(m.cog_deg, None);
        assert_eq!(m.heading_deg, None);
    }

    #[test]
    fn a_payload_with_a_long_run_of_ones_survives_bit_stuffing() {
        let payload = position_payload(&PositionReport {
            mmsi: 268_435_455,
            ..report()
        });
        let longest = payload
            .chunk_by(|a, b| a == b)
            .filter(|run| run[0])
            .map(<[bool]>::len)
            .max()
            .unwrap_or(0);
        assert!(
            longest >= 6,
            "fixture must force stuffing, longest run {longest}"
        );

        let m = only(run(&transmission(&payload)));
        assert_eq!(m.mmsi, 268_435_455);
        assert_eq!(m.heading_deg, Some(188));
    }

    #[test]
    fn a_corrupted_burst_emits_nothing() {
        let payload = position_payload(&report());
        let iq = framed(corrupted_burst(&payload, 100, RATE));
        assert!(run(&select(&iq)).is_empty());
        assert_eq!(only(run(&transmission(&payload))).mmsi, 244_670_316);
    }

    #[test]
    fn a_burst_no_retry_mends_counts_as_rejected() {
        let payload = position_payload(&report());
        let mut chan = sdrmm_decoder_test_support::Tallied::new(channel(AisChannel::A));
        let iq = select(&framed(corrupted_burst(&payload, 100, RATE)));
        assert!(run_blocks(&mut chan, &iq, &[997]).is_empty());
        assert!(
            chan.losses().rejected() >= 1,
            "rejected {}",
            chan.losses().rejected()
        );

        let mut chan = sdrmm_decoder_test_support::Tallied::new(channel(AisChannel::A));
        assert_eq!(
            run_blocks(&mut chan, &transmission(&payload), &[997]).len(),
            1
        );
        assert_eq!(chan.losses().rejected(), 0);
    }

    #[test]
    fn two_bursts_back_to_back_both_decode() {
        let first = position_payload(&report());
        let second = position_payload(&PositionReport {
            mmsi: 211_234_567,
            sog_kt: 0.0,
            ..report()
        });
        let mut iq = raw(&first);
        iq.extend(raw(&second));
        let msgs = run(&select(&iq));
        assert_eq!(msgs.len(), 2, "{msgs:?}");
        assert_eq!(msgs[0].mmsi, 244_670_316);
        assert_eq!(msgs[1].mmsi, 211_234_567);
        assert_eq!(msgs[1].sog_kt, Some(0.0));
    }

    #[test]
    fn ragged_block_splits_give_identical_results() {
        let iq = transmission(&static_payload(1_234_567, "SEA WOLF", "ZZ9", "HAMBURG"));
        let whole = run_blocks(&mut channel(AisChannel::A), &iq, &[iq.len()]);
        let ragged = run_blocks(
            &mut channel(AisChannel::A),
            &iq,
            &[1, 3, 512, 17, 4_096, 63],
        );
        assert_eq!(whole.len(), 1);
        assert_eq!(whole, ragged);
    }

    fn checksum_ok(sentence: &str) -> bool {
        let Some((body, tail)) = sentence.strip_prefix('!').and_then(|s| s.split_once('*')) else {
            return false;
        };
        let want = body.bytes().fold(0u8, |acc, b| acc ^ b);
        tail == format!("{want:02X}")
    }

    #[test]
    fn a_single_sentence_carries_the_channel_letter_and_a_valid_checksum() {
        let mut chan = channel(AisChannel::B);
        let msgs = run_blocks(
            &mut chan,
            &transmission(&position_payload(&report())),
            &[1_000],
        );
        let m = only(msgs);
        assert_eq!(m.ais_channel, 'B');
        assert!(checksum_ok(&m.nmea), "{}", m.nmea);
        assert!(m.nmea.starts_with("!AIVDM,1,1,,B,"), "{}", m.nmea);
        assert!(m.nmea.contains(",0*"), "{}", m.nmea);
    }

    fn dearmour_char(c: char) -> u8 {
        let v = c as u8 - 48;
        if v > 40 { v - 8 } else { v }
    }

    #[test]
    fn a_type_5_payload_splits_into_two_valid_sentences() {
        let payload = static_payload(244_670_316, "NAUTICA", "PBRT", "ROTTERDAM");
        let m = only(run(&transmission(&payload)));

        let parts: Vec<&str> = m.nmea.split('\n').collect();
        assert_eq!(parts.len(), 2, "{}", m.nmea);
        let mut bits = Vec::new();
        for (i, part) in parts.iter().enumerate() {
            assert!(checksum_ok(part), "{part}");
            let fields: Vec<&str> = part.split([',', '*']).collect();
            assert_eq!(fields[0], "!AIVDM");
            assert_eq!(fields[1], "2");
            assert_eq!(fields[2], (i + 1).to_string());
            assert_eq!(fields[3], "0", "sequential id");
            assert_eq!(fields[4], "A");
            assert_eq!(fields[6], if i == 0 { "0" } else { "2" });
            for c in fields[5].chars() {
                let v = dearmour_char(c);
                bits.extend((0..6).rev().map(|k| v >> k & 1 == 1));
            }
        }
        assert_eq!(bits.len(), 426);
        assert_eq!(&bits[..424], payload.as_slice());
        assert_eq!(&bits[424..], [false, false]);
    }

    #[test]
    fn decodes_through_a_receiver_frequency_error() {
        for offset_hz in [-1_200.0, -400.0, 400.0, 1_200.0] {
            let mut iq = raw(&position_payload(&report()));
            shift(&mut iq, offset_hz, RATE);
            assert_eq!(only(run(&select(&iq))).mmsi, 244_670_316, "{offset_hz} Hz");
        }
    }

    #[test]
    fn decodes_through_noise() {
        for seed in 1u32..=4 {
            let mut iq = raw(&static_payload(244_670_316, "NAUTICA", "PBRT", "ROTTERDAM"));
            add_noise(&mut iq, seed, 0.2);
            let m = only(run(&select(&iq)));
            assert_eq!(m.name.as_deref(), Some("NAUTICA"), "seed {seed}");
        }
    }

    #[test]
    fn mismatched_params_variant_is_rejected() {
        let mut chan = channel(AisChannel::A);
        let err = chan.apply(
            settings(ChannelParams::bare("am")),
            &mut ChannelOutputs::default(),
        );
        assert!(matches!(err, Err(ChannelError::InvalidSettings(_))));
        let built = AisChannelRx::new(
            ChannelCtx { input_rate: RATE },
            settings(ChannelParams::bare("am")),
        );
        assert!(matches!(built, Err(ChannelError::InvalidSettings(_))));
    }

    #[test]
    fn apply_switches_the_reported_channel_letter() {
        let mut chan = channel(AisChannel::A);
        chan.apply(ais_settings(AisChannel::B), &mut ChannelOutputs::default())
            .unwrap();
        let msgs = run_blocks(
            &mut chan,
            &transmission(&position_payload(&report())),
            &[512],
        );
        assert_eq!(only(msgs).ais_channel, 'B');
    }

    #[test]
    fn decodes_the_committed_fixture() {
        const FIXTURE: &[u8] =
            include_bytes!("../../../fixtures/ais_position_pre_cpm_240k.sigmf-data");
        const FIXTURE_RATE: f64 = 240_000.0;
        let mut wide: Vec<Complex<f32>> = FIXTURE
            .as_chunks::<8>()
            .0
            .iter()
            .map(|s| {
                Complex::new(
                    f32::from_le_bytes([s[0], s[1], s[2], s[3]]),
                    f32::from_le_bytes([s[4], s[5], s[6], s[7]]),
                )
            })
            .collect();
        shift(&mut wide, -25_000.0, FIXTURE_RATE);
        let decim = (FIXTURE_RATE / RATE) as usize;
        let mut narrow = Vec::new();
        Decimator::new(
            &design_lowpass(CHANNEL_TAPS, DESCRIPTOR.bandwidth_hz / 2.0 / FIXTURE_RATE),
            decim,
        )
        .process(&wide, &mut narrow);
        let m = only(run(&select(&framed(narrow))));
        assert_eq!(m.msg_type, 1);
        assert_eq!(m.mmsi, 211_234_560);
        assert_eq!(m.nav_status, Some(0));
        assert_eq!(m.sog_kt, Some(12.3));
        assert_eq!(m.cog_deg, Some(178.4));
        assert_eq!(m.heading_deg, Some(179));
        assert!((m.lat.unwrap() - 53.5413).abs() < 1e-4, "lat {:?}", m.lat);
        assert!((m.lon.unwrap() - 9.9846).abs() < 1e-4, "lon {:?}", m.lon);
    }

    #[test]
    fn a_240k_rendering_decodes_through_the_ddc_path() {
        const DEVICE_RATE: f64 = 240_000.0;
        let mut wide = burst(&position_payload(&report()), DEVICE_RATE);
        shift(&mut wide, 25_000.0, DEVICE_RATE);
        shift(&mut wide, -25_000.0, DEVICE_RATE);
        let mut narrow = Vec::new();
        Decimator::new(
            &design_lowpass(CHANNEL_TAPS, DESCRIPTOR.bandwidth_hz / 2.0 / DEVICE_RATE),
            (DEVICE_RATE / RATE) as usize,
        )
        .process(&wide, &mut narrow);
        assert_eq!(only(run(&select(&framed(narrow)))).mmsi, 244_670_316);
    }

    #[test]
    fn a_looped_replay_over_digital_silence_decodes() {
        let one_pass = {
            let mut iq = burst(&position_payload(&report()), RATE);
            let pad = RATE as usize - iq.len();
            iq.extend(silence(pad));
            iq
        };
        let mut iq = one_pass.clone();
        iq.extend(one_pass);
        let msgs = run(&select(&iq));
        assert!(!msgs.is_empty(), "no pass of the loop decoded");
        for m in msgs {
            assert_eq!(m.mmsi, 244_670_316);
        }
    }

    #[test]
    fn wrong_input_rate_is_rejected() {
        let built = AisChannelRx::new(
            ChannelCtx {
                input_rate: 240_000.0,
            },
            ais_settings(AisChannel::A),
        );
        assert!(matches!(built, Err(ChannelError::InvalidSettings(_))));
    }

    fn armoured_bits(payload: &str) -> Vec<bool> {
        let mut bits = Vec::with_capacity(payload.len() * 6);
        for ch in payload.chars() {
            let mut v = ch as u8 - 48;
            if v > 40 {
                v -= 8;
            }
            for k in (0..6).rev() {
                bits.push(v >> k & 1 == 1);
            }
        }
        bits
    }

    const REFERENCE_SENTENCES: [(&str, u32, f64, f64); 3] = [
        (
            "177KQJ5000G?tO`K>RA1wUbN0TKH",
            477_553_000,
            47.582_833,
            -122.345_833,
        ),
        (
            "15M67FC000G?ufbE`FepT@3n00Sa",
            366_053_209,
            37.802_117,
            -122.341_617,
        ),
        (
            "B6CdCm0t3`tba35f@V9faHi7kP06",
            423_302_100,
            40.005_283,
            53.010_996,
        ),
    ];

    #[test]
    fn fields_read_most_significant_bit_first_from_the_deframed_octets() {
        for (payload, mmsi, lat, lon) in REFERENCE_SENTENCES {
            let octets = sdrmm_dsp::pack_msb(&armoured_bits(payload));
            let m = decode(&octets, octets.len() * 8, 'A', String::new()).unwrap();
            assert_eq!(m.mmsi, mmsi, "{payload}");
            assert!(
                (m.lat.unwrap() - lat).abs() < 1e-4,
                "{payload} lat {:?}",
                m.lat
            );
            assert!(
                (m.lon.unwrap() - lon).abs() < 1e-4,
                "{payload} lon {:?}",
                m.lon
            );
        }
    }

    fn reference(payload: &str) -> AisMessage {
        let octets = sdrmm_dsp::pack_msb(&armoured_bits(payload));
        decode(&octets, octets.len() * 8, 'A', String::new()).unwrap()
    }

    fn assert_at(m: &AisMessage, lat: f64, lon: f64) {
        let near = |got: Option<f64>, want: f64| got.is_some_and(|v| (v - want).abs() < 1e-4);
        assert!(near(m.lat, lat) && near(m.lon, lon), "{m:?}");
    }

    #[test]
    fn base_stations_and_sar_aircraft_decode_their_published_positions() {
        let base = reference("403OviQuMGCqWrRO9>E6fE700@GO");
        assert_eq!((base.msg_type, base.mmsi), (4, 3_669_702));
        assert_at(&base, 36.883_767, -76.352_362);

        let sar = reference("91b55wi;hbOS@OdQAC062Ch2089h");
        assert_eq!((sar.msg_type, sar.mmsi), (9, 111_232_511));
        assert_at(&sar, 58.144, -6.278_843);
        assert_eq!((sar.sog_kt, sar.cog_deg), (Some(42.0), Some(154.5)));
    }

    #[test]
    fn extended_class_b_aids_and_long_range_reports_decode() {
        let class_b = reference("C5N3SRgPEnJGEBT>NhWAwwo862PaLELTBJ:V00000000S0D:R220");
        assert_eq!((class_b.msg_type, class_b.mmsi), (19, 367_059_850));
        assert_eq!(class_b.name.as_deref(), Some("CAPT.J.RIMES"));
        assert_at(&class_b, 29.543_695, -88.810_392);
        assert_eq!((class_b.sog_kt, class_b.cog_deg), (Some(8.7), Some(335.9)));
        assert_eq!(class_b.heading_deg, None);

        let aid = reference("E1mg=5J1T4W0h97aRh6ba84<h2d;W:Te=eLvH50```q:D44QDlp0C1DU00");
        assert_eq!((aid.msg_type, aid.mmsi), (21, 123_456_789));
        assert_eq!(aid.name.as_deref(), Some("CHINA ROSE MURPHY EXPRESS ALERT"));
        assert_at(&aid, 47.920_618, -122.698_592);

        let long_range = reference("KC5E2b@U19PFdLbL");
        assert_eq!((long_range.msg_type, long_range.mmsi), (27, 206_914_217));
        assert_at(&long_range, 4.84, 137.023_333);
        assert_eq!(
            (long_range.sog_kt, long_range.cog_deg),
            (Some(57.0), Some(167.0))
        );
    }

    #[test]
    fn reference_sentences_decode_to_their_published_positions() {
        for (payload, mmsi, lat, lon) in REFERENCE_SENTENCES {
            let m = only(run(&transmission(&armoured_bits(payload))));
            assert_eq!(m.mmsi, mmsi, "{payload}");
            assert!(
                (m.lat.unwrap() - lat).abs() < 1e-4,
                "{payload} lat {:?}",
                m.lat
            );
            assert!(
                (m.lon.unwrap() - lon).abs() < 1e-4,
                "{payload} lon {:?}",
                m.lon
            );
            assert!(m.nmea.contains(payload), "{}", m.nmea);
        }
    }
}
