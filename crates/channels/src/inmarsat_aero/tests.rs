use crate::inmarsat_aero::InmarsatAeroParams;
use num_complex::Complex;
use sdrmm_decoder::NativeChannel;
use sdrmm_wire::ChannelParams;
use serde_json::Value;

use super::{
    InmarsatAeroChannel, acars_block,
    decoder::{AeroChannelDecoder, AeroEvent, INPUT_RATE},
    frame::FrameEncoder,
    frame::{CODED_BITS, FRAME_BITS, FrameHeader, block_bits_for},
    framer::{DecodedFrame, FRAME_UNITS, FrameSink, Framer, MergeTiming},
    modulate::modulate,
    oqpsk::{self, HrFramer, hr_frame_bits, modulate_oqpsk},
    su, to_message,
};
use sdrmm_decoder::link::{self, DataLinkMessage, Quality};
use sdrmm_decoder::{Channel, ChannelCtx, ChannelOutputs, Tally};
use sdrmm_decoder_test_support::settings;
use sdrmm_decoder_test_support::xng;
use sdrmm_decoder_test_support::{add_awgn, awgn};

const ADSC_TEXT: &str =
    "/BOMASAI.ADS.VT-ANB072501A070A988CA73248F0E5DC10200000F5EE1ABC000102B885E0A19F5";
const CHUNKS: [usize; 7] = [997, 1, 4_096, 65, 2_048, 7, 1_024];

/// Adds white noise `es_n0_db` below a signal of `power` sent at `samples_per_bit`.
pub(super) fn add_es_n0_noise(
    iq: &mut [Complex<f32>],
    power: f64,
    samples_per_bit: f64,
    es_n0_db: f64,
    seed: u64,
) {
    let sigma = (power * samples_per_bit / 10f64.powf(es_n0_db / 10.0) / 2.0).sqrt();
    add_awgn(iq, sigma as f32, seed);
}

pub(super) fn acars_user() -> Vec<u8> {
    let mut user = vec![0xFF, 0xFF];
    user.extend(acars_block::build(
        '2', "VT-ANB", None, "B6", 'A', None, None, ADSC_TEXT, false,
    ));
    user
}

/// The report of [`acars_user`] as a downlink of two blocks.
pub(super) fn acars_halves() -> [Vec<u8>; 2] {
    let (head, tail) = ADSC_TEXT.split_at(40);
    [('4', "M11A", head, true), ('5', "M11B", tail, false)].map(|(id, msg_num, text, more)| {
        let mut user = vec![0xFF, 0xFF];
        user.extend(acars_block::build(
            '2',
            "VT-ANB",
            None,
            "B6",
            id,
            Some(msg_num),
            Some("AI0142"),
            text,
            more,
        ));
        user
    })
}

pub(super) fn assert_joined(messages: impl Iterator<Item = DataLinkMessage>) {
    let acars: Vec<_> = messages
        .filter(|message| message.message_type == "acars")
        .collect();
    assert_eq!(acars.len(), 2, "{acars:?}");
    assert_eq!(acars[0].details["assstat"], "in progress");
    assert_eq!(acars[1].text.as_deref(), Some(ADSC_TEXT));
    assert_eq!(acars[1].details["reassembled"], true);
    assert_eq!(acars[1].details["app"]["app"], "adsc");
}

pub(super) fn frames_bits(rate: u32, units: &[Vec<u8>], frames: usize) -> Vec<u8> {
    let mut encoder = FrameEncoder::new(rate);
    let mut bits: Vec<u8> = (0..160).map(|index| (index % 2) as u8).collect();
    let mut padded = units.to_vec();
    while padded.len() < frames * 6 || !padded.len().is_multiple_of(6) {
        padded.push(su::fill_su());
    }
    for (index, chunk) in padded.chunks(6).enumerate() {
        let bytes: Vec<u8> = chunk.iter().flatten().copied().collect();
        bits.extend(encoder.encode(&bytes, index as u8));
    }
    bits.extend((0..64).map(|index| (index % 2) as u8));
    bits
}

pub(super) fn p_channel_bits(rate: u32) -> Vec<u8> {
    frames_bits(
        rate,
        &su::build_isu_chain(0xA1B2C3, 0x44, 1, 7, &acars_user()),
        1,
    )
}

fn control_bits(su10: Vec<u8>) -> Vec<u8> {
    frames_bits(600, &[su::su_with_crc(su10)], 2)
}

pub(super) fn high_rate_bits() -> Vec<u8> {
    let mut units = su::build_isu_chain(0xA1B2C3, 0x44, 1, 7, &acars_user());
    while !units.len().is_multiple_of(26) {
        units.push(su::fill_su());
    }
    let mut encoder = FrameEncoder::new(oqpsk::BIT_RATE);
    let mut idle = 0x1234_5678_9abc_def0u64;
    let mut bits: Vec<u8> = (0..18_000)
        .map(|_| {
            idle = idle
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((idle >> 33) & 1) as u8
        })
        .collect();
    for (index, chunk) in units.chunks(26).enumerate() {
        let bytes: Vec<u8> = chunk.iter().flatten().copied().collect();
        bits.extend(hr_frame_bits(&mut encoder, &bytes, index as u8));
    }
    bits.extend((0..400).map(|index| (index % 2) as u8));
    bits
}

fn msk(bits: &[u8], rate: u32, cfo: f64, noise: f32, seed: u64) -> Vec<Complex<f32>> {
    let mut iq = modulate(bits, f64::from(rate), INPUT_RATE, cfo, 0.5);
    add_awgn(&mut iq, noise, seed);
    iq
}

fn decoder_events(iq: &[Complex<f32>]) -> Vec<AeroEvent> {
    let mut decoder = AeroChannelDecoder::new();
    let mut events = Vec::new();
    for chunk in iq.chunks(4096) {
        decoder.process(chunk, &mut events, &mut Tally::default());
    }
    events
}

fn chunked(iq: &[Complex<f32>]) -> impl Iterator<Item = &[Complex<f32>]> {
    let mut position = 0;
    CHUNKS.iter().cycle().map_while(move |&length| {
        if position >= iq.len() {
            return None;
        }
        let end = (position + length).min(iq.len());
        let chunk = &iq[position..end];
        position = end;
        Some(chunk)
    })
}

pub(super) fn ours(iq: &[Complex<f32>]) -> Vec<DataLinkMessage> {
    let mut channel = InmarsatAeroChannel::new(
        ChannelCtx::at(INPUT_RATE),
        settings(
            ChannelParams::new("inmarsat_aero", &InmarsatAeroParams::default())
                .expect("inmarsat_aero settings"),
        ),
    )
    .expect("channel");
    let mut out = ChannelOutputs::default();
    let mut messages = Vec::new();
    for chunk in chunked(iq) {
        out.reset();
        channel.process(chunk, &mut out);
        messages.extend(
            out.events
                .drain(..)
                .filter_map(|event| sdrmm_decoder::link::read(&event, "inmarsat_aero")),
        );
    }
    messages
}

pub(super) fn reference(iq: &[Complex<f32>]) -> Vec<DataLinkMessage> {
    let mut decoder = xng_mode_aero::AeroChannelDecoder::new(INPUT_RATE, 0.0).expect("xng");
    let source = xng_types::Provenance {
        station: xng_types::StationIdentity::new("SDRmm"),
        app: xng_types::AppInfo {
            name: "SDRmm".to_owned(),
            version: String::new(),
        },
        sdr: None,
        channel: None,
    };
    let mut messages = Vec::new();
    for chunk in chunked(iq) {
        for event in decoder.process(chunk) {
            let message = xng_mode_aero::to_message(&event, 0, 0.0, source.clone());
            messages.push(link::message(
                &message.body,
                &xng::FIELDS,
                Quality {
                    crc_ok: message.decode.crc_ok,
                    fec_corrected: message.decode.fec_corrected,
                    snr_db: message.signal.snr_db,
                    frequency_error_hz: message.signal.freq_skew_hz,
                },
                message.raw.as_deref(),
            ));
        }
    }
    messages
}

fn ported(iq: &[Complex<f32>]) -> Vec<DataLinkMessage> {
    let mut decoder = AeroChannelDecoder::discriminator_only();
    let mut events = Vec::new();
    for chunk in chunked(iq) {
        decoder.process(chunk, &mut events, &mut Tally::default());
    }
    events.iter().map(to_message).collect()
}

fn same_content(a: &DataLinkMessage, b: &DataLinkMessage) -> bool {
    a.message_type == b.message_type
        && a.station == b.station
        && a.text == b.text
        && a.raw == b.raw
        && a.crc_ok == b.crc_ok
}

fn assert_equivalent(iq: &[Complex<f32>]) -> Vec<DataLinkMessage> {
    let reference = reference(iq);
    assert_eq!(ported(iq), reference);
    let ours = ours(iq);
    for message in &reference {
        assert!(
            ours.iter()
                .any(|candidate| same_content(candidate, message)),
            "combined detection lost {} {:?}",
            message.message_type,
            message.station
        );
    }
    ours
}

fn su_event<'a>(events: &'a [AeroEvent], su_type: &str) -> &'a Value {
    events
        .iter()
        .find_map(|event| {
            event
                .su_event
                .as_ref()
                .filter(|value| value["su_type"] == su_type)
        })
        .unwrap_or_else(|| panic!("{su_type} decoded"))
}

fn addressed(type_byte: u8, aes: [u8; 3], ges: u8) -> Vec<u8> {
    let mut su10 = vec![0u8; 10];
    su10[0] = type_byte;
    su10[1..4].copy_from_slice(&aes);
    su10[4] = ges;
    su10
}

#[test]
fn decodes_acars_at_600_and_1200_bps() {
    for (rate, cfo) in [(600u32, 30.0), (1200, -45.0)] {
        let events = decoder_events(&msk(&p_channel_bits(rate), rate, cfo, 0.02, 7));
        let event = events
            .iter()
            .find(|event| event.acars.is_some())
            .expect("ACARS event");
        assert_eq!(event.bit_rate, rate);
        assert_eq!(event.user.aes_id, "A1B2C3");
        let block = event.acars.as_ref().expect("block");
        assert!(block.crc_ok);
        assert_eq!(block.core.tail.as_deref(), Some("VT-ANB"));
        assert_eq!(block.core.label, "B6");
    }
}

#[test]
fn channel_reports_acars_as_a_datalink_message() {
    let messages = ours(&msk(&p_channel_bits(600), 600, 0.0, 0.0, 1));
    let message = messages
        .iter()
        .find(|message| message.message_type == "acars")
        .expect("ACARS message");
    assert!(message.crc_ok);
    assert_eq!(message.station.as_deref(), Some("VT-ANB"));
    assert_eq!(message.text.as_deref(), Some(ADSC_TEXT));
    assert_eq!(message.fec_corrected, Some(0));
}

#[test]
fn an_acars_message_over_two_user_data_units_is_joined() {
    let [head, tail] = acars_halves();
    let mut units = su::build_isu_chain(0xA1B2C3, 0x44, 1, 7, &head);
    units.extend(su::build_isu_chain(0xA1B2C3, 0x44, 1, 8, &tail));
    let bits = frames_bits(600, &units, 1);
    assert_joined(ours(&msk(&bits, 600, 30.0, 0.02, 7)).into_iter());
}

#[test]
fn control_units_decode_end_to_end() {
    let events = decoder_events(&msk(
        &control_bits(addressed(0x11, [0xC0, 0xFF, 0xEE], 0x05)),
        600,
        30.0,
        0.02,
        3,
    ));
    let log_on = su_event(&events, "log-control");
    assert_eq!(log_on["event"], "log-on-confirm");
    assert_eq!(log_on["aes_id"], "C0FFEE");
    let mut announcement = addressed(0x21, [0xA1, 0xB2, 0xC3], 0x44);
    announcement[6..10].copy_from_slice(&[0x0F, 0xA0, 0x07, 0xD0]);
    let events = decoder_events(&msk(&control_bits(announcement), 600, 30.0, 0.02, 3));
    let value = su_event(&events, "call-announcement");
    assert_eq!(value["receive_mhz"], 4000.0 * 0.0025 + 1510.0);
    assert_eq!(value["transmit_mhz"], 2000.0 * 0.0025 + 1611.5);
}

#[test]
fn satellite_and_frame_header_reach_the_message() {
    let mut su10 = vec![0u8; 10];
    su10[0] = 0x0C;
    su10[2] = 0x29;
    su10[3] = 0x40;
    su10[5] = 200;
    su10[6] = 0x01;
    su10[7] = 0x23;
    let messages = ours(&msk(&control_bits(su10), 600, 30.0, 0.02, 5));
    let details = &messages
        .iter()
        .find(|message| message.message_type == "satellite-id")
        .expect("satellite-id message")
        .details["details"];
    assert_eq!(details["resolved_satellite"]["satellite_id"], 20);
    assert_eq!(details["resolved_satellite"]["region"], "AOR-W");
    assert_eq!(details["beam"], "global");
    assert_eq!(details["channel"], "p-channel");
    assert_eq!(details["line_bit_rate"], 600);
    assert_eq!(details["frame_header"]["format_id"], 1);
    assert_eq!(details["superframe_lock"]["carrier_state"], "searching");
}

#[test]
fn high_rate_framing_at_bit_level() {
    let bits = high_rate_bits();
    for inverted_rail in [false, true] {
        let mut framer = HrFramer::new();
        let mut sink = FrameSink::new(None);
        let mut losses = Tally::default();
        for (index, &bit) in bits.iter().enumerate() {
            let bit = bit ^ u8::from(inverted_rail && index % 2 == 0);
            if let Some(frame) = framer.push(if bit == 1 { 1.0 } else { -1.0 }, bit, index as u64) {
                sink.offer(0, index as u64, frame, &mut losses);
            }
        }
        let user = sink.users.first().expect("user data reassembles");
        let block = su::parse_acars(&user.data).expect("ACARS parses");
        assert!(block.crc_ok);
        assert_eq!(block.core.tail.as_deref(), Some("VT-ANB"));
    }
}

#[test]
fn low_rate_framer_tolerates_two_uw_errors() {
    let mut bits = p_channel_bits(1200);
    bits[160] ^= 1;
    bits[170] ^= 1;
    let mut framer = Framer::new(1200, false);
    let mut sink = FrameSink::new(None);
    let mut losses = Tally::default();
    for (index, &bit) in bits.iter().enumerate() {
        if let Some(frame) = framer.push(if bit == 1 { 1.0 } else { -1.0 }, bit, index as u64) {
            sink.offer(0, index as u64, frame, &mut losses);
        }
    }
    assert_eq!(sink.users.len(), 1);
}

/// The first frame of an ACARS chain, with only the units `valid` names passing their CRC.
fn chain_frame(valid: &[bool], ended: u64, fec_corrected: u32) -> DecodedFrame {
    let units = su::build_isu_chain(0xA1B2C3, 0x44, 1, 7, &acars_user());
    DecodedFrame {
        header: FrameHeader::from_u16(0x1000),
        units: std::array::from_fn(|at| {
            let passes = valid.get(at).copied().unwrap_or(false);
            passes.then(|| units[at].as_slice().try_into().expect("unit"))
        }),
        unit_count: valid.len().min(FRAME_UNITS),
        fec_corrected,
        ended,
    }
}

fn merging_sink() -> FrameSink {
    FrameSink::new(Some(MergeTiming {
        window: 600,
        settle: 16,
    }))
}

#[test]
fn sink_merges_units_from_both_detectors() {
    let units = su::build_isu_chain(0xA1B2C3, 0x44, 1, 7, &acars_user());
    let frame = |valid: &[bool], ended| chain_frame(valid, ended, 3);
    let mut sink = merging_sink();
    let mut losses = Tally::default();
    sink.offer(
        0,
        1_000,
        frame(&[true, false, true, false, true, false], 1_000),
        &mut losses,
    );
    sink.offer(
        1,
        1_002,
        frame(&[false, true, false, true, false, true], 1_002),
        &mut losses,
    );
    sink.offer(0, 2_200, frame(&[true; 6], 2_200), &mut losses);
    sink.expire(3_000, &[None, None], &mut losses);
    assert_eq!(sink.lock.status().match_count, 0);
    assert_eq!(sink.last_fec_corrected, Some(3));
    let mut reassembler = su::Reassembler::default();
    let expected = units[..6]
        .iter()
        .filter_map(|unit| reassembler.push(unit))
        .count();
    assert!(sink.users.len() >= expected);
}

#[test]
fn sink_counts_units_no_detector_recovered() {
    let frame = |valid: &[bool], ended| chain_frame(valid, ended, 0);
    let mut sink = merging_sink();
    let mut losses = Tally::default();
    sink.offer(
        0,
        1_000,
        frame(&[true, false, true, false, true, false], 1_000),
        &mut losses,
    );
    sink.offer(
        1,
        1_002,
        frame(&[false, false, true, true, true, true], 1_002),
        &mut losses,
    );
    sink.offer(
        0,
        2_200,
        frame(&[true, true, true, true, false, true], 2_200),
        &mut losses,
    );
    sink.expire(3_000, &[None, None], &mut losses);
    assert_eq!(losses.rejected(), 2);
}

/// One detector lets a frame go at its edge when it misses the next unique word, while the
/// other still holds the same frame until the next one settles its end.
#[test]
fn sink_waits_for_the_twin_another_detector_still_holds() {
    let frame = |valid: &[bool], ended| chain_frame(valid, ended, 0);
    let mut sink = merging_sink();
    let mut losses = Tally::default();
    sink.offer(
        0,
        1_040,
        frame(&[true, false, true, false, true, false], 1_000),
        &mut losses,
    );
    for now in [1_100, 1_600, 2_100] {
        sink.expire(now, &[None, Some(1_003)], &mut losses);
    }
    assert!(sink.last_header.is_none());
    sink.offer(
        1,
        2_200,
        frame(&[false, true, false, true, false, true], 1_003),
        &mut losses,
    );
    sink.expire(2_300, &[None, None], &mut losses);
    assert_eq!(losses.rejected(), 0);
    assert!(sink.last_header.is_some());
}

/// One detector can let a frame go when the next settles it and that next one go at its edge
/// a few bits later, both before the other detector reads the same block.
#[test]
fn sink_pairs_twins_that_come_after_a_detector_moved_on() {
    let frame = |valid: &[bool], ended, counter: u16| DecodedFrame {
        header: FrameHeader::from_u16(0x1000 | counter),
        ..chain_frame(valid, ended, 0)
    };
    let odd = [true, false, true, false, true, false];
    let even = [false, true, false, true, false, true];
    let mut sink = merging_sink();
    let mut losses = Tally::default();
    sink.offer(0, 4_000, frame(&odd, 1_000, 1), &mut losses);
    sink.offer(0, 4_000, frame(&odd, 3_000, 2), &mut losses);
    sink.offer(1, 4_000, frame(&even, 1_004, 1), &mut losses);
    sink.expire(4_000, &[None, Some(3_004)], &mut losses);
    assert_eq!(
        sink.last_header.map(|header| header.frame_counter2),
        Some(1)
    );
    sink.offer(1, 5_000, frame(&even, 3_004, 2), &mut losses);
    sink.expire(5_000, &[None, None], &mut losses);
    assert_eq!(
        sink.last_header.map(|header| header.frame_counter2),
        Some(2)
    );
    assert_eq!(losses.rejected(), 0);
}

#[test]
fn sink_lets_a_lone_frame_go_once_no_twin_is_held() {
    let mut sink = merging_sink();
    let mut losses = Tally::default();
    sink.offer(0, 1_040, chain_frame(&[true; 6], 1_000, 0), &mut losses);
    sink.expire(1_100, &[None, Some(2_400)], &mut losses);
    assert!(sink.last_header.is_some());
}

fn run(channel: &mut InmarsatAeroChannel, iq: &[Complex<f32>]) -> Vec<DataLinkMessage> {
    let mut out = ChannelOutputs::default();
    let mut messages = Vec::new();
    for chunk in iq.chunks(4_096) {
        out.reset();
        channel.process(chunk, &mut out);
        messages.extend(
            out.events
                .drain(..)
                .filter_map(|event| link::read(&event, "inmarsat_aero")),
        );
    }
    messages
}

#[test]
fn a_retune_forgets_the_satellite() {
    let open = || {
        InmarsatAeroChannel::new(
            ChannelCtx::at(INPUT_RATE),
            settings(
                ChannelParams::new("inmarsat_aero", &InmarsatAeroParams::default())
                    .expect("inmarsat_aero settings"),
            ),
        )
        .expect("channel")
    };
    let mut channel = open();
    let mut satellite = vec![0u8; 10];
    satellite[0] = 0x0C;
    satellite[2] = 0x29;
    satellite[3] = 0x40;
    satellite[5] = 200;
    satellite[6] = 0x01;
    satellite[7] = 0x23;
    let resolved =
        |message: &DataLinkMessage| !message.details["details"]["resolved_satellite"].is_null();
    let before = run(
        &mut channel,
        &msk(&control_bits(satellite), 600, 30.0, 0.02, 5),
    );
    assert!(before.iter().any(resolved));
    sdrmm_decoder_test_support::retune(&mut channel, &mut ChannelOutputs::default(), open);
    let log_on = addressed(0x11, [0xC0, 0xFF, 0xEE], 0x05);
    let after = run(
        &mut channel,
        &msk(&control_bits(log_on), 600, 30.0, 0.02, 3),
    );
    assert!(!after.is_empty());
    assert!(!after.iter().any(resolved), "{after:?}");
}

#[test]
fn a_retune_hands_out_the_frame_still_waiting_for_its_successor() {
    let mut bits = p_channel_bits(600);
    bits.truncate(bits.len() - 64 + 12);
    let iq = msk(&bits, 600, 30.0, 0.02, 7);
    let mut channel = InmarsatAeroChannel::new(
        ChannelCtx::at(INPUT_RATE),
        settings(
            ChannelParams::new("inmarsat_aero", &InmarsatAeroParams::default())
                .expect("inmarsat_aero settings"),
        ),
    )
    .expect("channel");
    let acars = |message: &DataLinkMessage| message.message_type == "acars" && message.crc_ok;
    assert!(!run(&mut channel, &iq).iter().any(acars));
    let mut out = ChannelOutputs::default();
    channel.retuned(&mut out);
    let handed: Vec<DataLinkMessage> = out
        .events
        .iter()
        .filter_map(|event| link::read(event, "inmarsat_aero"))
        .collect();
    assert!(handed.iter().any(acars), "{handed:?}");
    assert_eq!(out.losses().skipped(), 0);
}

#[test]
fn a_retune_books_the_frame_it_cuts() {
    let mut bits = p_channel_bits(600);
    bits.truncate(160 + FRAME_BITS / 2);
    let iq = msk(&bits, 600, 30.0, 0.02, 7);
    let mut channel = InmarsatAeroChannel::new(
        ChannelCtx::at(INPUT_RATE),
        settings(
            ChannelParams::new("inmarsat_aero", &InmarsatAeroParams::default())
                .expect("inmarsat_aero settings"),
        ),
    )
    .expect("channel");
    assert!(run(&mut channel, &iq).is_empty());
    let mut out = ChannelOutputs::default();
    channel.retuned(&mut out);
    assert!(out.events.is_empty());
    assert_eq!(out.losses(), Tally::new(0, 1));
    channel.retuned(&mut out);
    assert_eq!(out.losses(), Tally::new(0, 1));
}

/// How many bits after its last each frame of `bits` left a framer.
fn release_delays(rate: u32, bits: &[u8]) -> Vec<u64> {
    let mut framer = Framer::new(rate, false);
    bits.iter()
        .enumerate()
        .filter_map(|(index, &bit)| {
            let at = index as u64;
            let frame = framer.push(if bit == 1 { 1.0 } else { -1.0 }, bit, at)?;
            Some(at - frame.ended)
        })
        .collect()
}

/// The unique word, the header and one interleaver block of the frame after.
fn hold_bits(rate: u32) -> usize {
    FRAME_BITS - CODED_BITS + block_bits_for(rate)
}

#[test]
fn a_frame_goes_one_interleaver_block_into_the_next() {
    for (rate, hold) in [(600, 432), (1200, 624)] {
        assert_eq!(hold_bits(rate), hold);
        let delays = release_delays(rate, &continuous_bits(rate, 2));
        let (edge, followed) = delays.split_last().expect("frames");
        assert!(followed.len() >= 2, "{delays:?}");
        assert!(
            followed.iter().all(|&bits| bits == hold as u64),
            "{rate} bit/s {delays:?}"
        );
        assert_eq!(*edge, 32, "the last goes at its edge");
    }
}

/// How many samples the channel had heard when it first gave a whole ACARS block.
fn acars_heard_after(iq: &[Complex<f32>]) -> Option<usize> {
    let mut channel = InmarsatAeroChannel::new(
        ChannelCtx::at(INPUT_RATE),
        settings(
            ChannelParams::new("inmarsat_aero", &InmarsatAeroParams::default())
                .expect("inmarsat_aero settings"),
        ),
    )
    .expect("channel");
    let mut out = ChannelOutputs::default();
    let mut heard = 0;
    iq.chunks(960).find_map(|chunk| {
        out.reset();
        channel.process(chunk, &mut out);
        heard += chunk.len();
        out.events
            .iter()
            .filter_map(|event| link::read(event, "inmarsat_aero"))
            .any(|message| message.message_type == "acars" && message.crc_ok)
            .then_some(heard)
    })
}

/// A whole frame was the wait before: 1200 bits, two seconds at 600 bit/s.
#[test]
fn an_acars_block_is_out_one_interleaver_block_after_its_last_frame() {
    for rate in [600u32, 1200] {
        let mut units: Vec<Vec<u8>> = (0..12).map(|_| su::fill_su()).collect();
        units.extend(su::build_isu_chain(0xA1B2C3, 0x44, 1, 7, &acars_user()));
        let carrying = units.len().div_ceil(6);
        let bits = frames_bits(rate, &units, carrying + 2);
        let samples_per_bit = INPUT_RATE as usize / rate as usize;
        let last_ended = (160 + carrying * FRAME_BITS) * samples_per_bit;
        let heard = acars_heard_after(&msk(&bits, rate, 30.0, 0.02, 7)).expect("ACARS");
        let waited = heard.saturating_sub(last_ended) / samples_per_bit;
        let hold = hold_bits(rate);
        assert!(
            (hold..hold + 60).contains(&waited),
            "{rate} bit/s waited {waited} bits"
        );
    }
}

#[test]
fn decodes_acars_at_10500_bps() {
    let mut iq = modulate_oqpsk(&high_rate_bits(), oqpsk::CHANNEL_RATE_HR, 120.0, 0.5);
    add_awgn(&mut iq, 0.02, 0xaa55_1234_9999_0001);
    let events = decoder_events(&iq);
    let event = events
        .iter()
        .find(|event| event.acars.is_some())
        .expect("ACARS at 10.5k");
    assert_eq!(event.bit_rate, 10_500);
    assert!(event.acars.as_ref().is_some_and(|block| block.crc_ok));
}

fn scope_of(channel: super::AeroChannel, iq: &[Complex<f32>]) -> sdrmm_decoder::SymbolTap {
    let mut channel = InmarsatAeroChannel::new(
        ChannelCtx::at(INPUT_RATE),
        settings(
            ChannelParams::new("inmarsat_aero", &InmarsatAeroParams { channel })
                .expect("inmarsat_aero settings"),
        ),
    )
    .expect("channel");
    let mut out = ChannelOutputs::default();
    out.symbols.set_wanted(true);
    for chunk in iq.chunks(4_096) {
        out.symbols.clear();
        channel.process(chunk, &mut out);
    }
    out.symbols
}

#[test]
fn the_scope_sees_four_tight_qpsk_clusters_at_10500_bps() {
    let iq = modulate_oqpsk(&high_rate_bits(), oqpsk::CHANNEL_RATE_HR, 120.0, 0.5);
    let tap = scope_of(super::AeroChannel::P, &iq);
    assert_eq!(tap.plane, Some(sdrmm_wire::SymbolPlane::Complex));
    assert_eq!(tap.reference.len(), 8);
    assert!(tap.symbols.len() >= 2 * 100, "{} values", tap.symbols.len());
    assert_eq!(tap.symbol_rate, 5_250.0);
    assert!(tap.evm < 0.15, "EVM {}", tap.evm);
    assert!(
        (tap.freq_error_hz - 120.0).abs() < 10.0,
        "{}",
        tap.freq_error_hz
    );
}

#[test]
fn the_scope_sees_two_tight_msk_levels_at_1200_bps() {
    let iq = modulate(&continuous_bits(1200, 4), 1_200.0, INPUT_RATE, -45.0, 0.5);
    let tap = scope_of(super::AeroChannel::P, &iq);
    assert_eq!(tap.plane, Some(sdrmm_wire::SymbolPlane::Level));
    assert_eq!(tap.reference.len(), 2);
    assert!(!tap.symbols.is_empty());
    assert_eq!(tap.symbol_rate, 1_200.0);
    assert!(tap.evm < 0.15, "EVM {}", tap.evm);
    assert!(
        (tap.freq_error_hz + 45.0).abs() < 10.0,
        "{}",
        tap.freq_error_hz
    );
}

#[test]
fn the_scope_sees_four_tight_qpsk_clusters_on_the_c_channel() {
    let mut scrambled = 0x0fed_cba9_8765_4321u64;
    let bits: Vec<u8> = (0..30_000)
        .map(|_| {
            scrambled = scrambled
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((scrambled >> 33) & 1) as u8
        })
        .collect();
    let iq = oqpsk::modulate_oqpsk_rate(&bits, 8_400.0, 0.6, oqpsk::CHANNEL_RATE_HR, 60.0, 0.5);
    let tap = scope_of(super::AeroChannel::C, &iq);
    assert_eq!(tap.plane, Some(sdrmm_wire::SymbolPlane::Complex));
    assert_eq!(tap.reference.len(), 8);
    assert!(tap.symbols.len() >= 2 * 100, "{} values", tap.symbols.len());
    assert_eq!(tap.symbol_rate, 4_200.0);
    assert!(tap.evm < 0.05, "EVM {}", tap.evm);
}

#[test]
fn matches_xng_on_low_rate_acars() {
    for (rate, cfo) in [(600u32, 30.0), (1200, -45.0)] {
        let messages = assert_equivalent(&msk(&p_channel_bits(rate), rate, cfo, 0.02, 11));
        assert!(
            messages
                .iter()
                .any(|message| message.message_type == "acars")
        );
    }
}

#[test]
fn matches_xng_on_control_units() {
    for type_byte in [0x0C, 0x11, 0x21, 0x28, 0x40, 0x51, 0x05, 0x74] {
        let mut su10 = addressed(type_byte, [0x12, 0x34, 0x56], 0x2A);
        su10[5..10].copy_from_slice(&[200, 0x81, 0x23, 0x10, 0x01]);
        let messages = assert_equivalent(&msk(&control_bits(su10), 600, 30.0, 0.02, 13));
        assert!(!messages.is_empty(), "type 0x{type_byte:02X}");
    }
}

#[test]
fn matches_xng_on_high_rate_acars() {
    let mut iq = modulate_oqpsk(&high_rate_bits(), oqpsk::CHANNEL_RATE_HR, 120.0, 0.5);
    add_awgn(&mut iq, 0.02, 0xaa55_1234_9999_0001);
    let messages = assert_equivalent(&iq);
    assert!(
        messages
            .iter()
            .any(|message| message.message_type == "acars")
    );
}

pub(super) fn offair() -> Vec<Complex<f32>> {
    const FIXTURE: &[u8] =
        include_bytes!("../../../../fixtures/inmarsat_aero_offair_48k.sigmf-data");
    FIXTURE
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&[i0, i1, q0, q1]| {
            Complex::new(
                f32::from(i16::from_le_bytes([i0, i1])) / 32768.0,
                f32::from(i16::from_le_bytes([q0, q1])) / 32768.0,
            )
        })
        .collect()
}

/// The recording, then the quiet a receiver keeps hearing while its last frame waits for one
/// to follow.
fn offair_then_quiet() -> Vec<Complex<f32>> {
    let mut iq = offair();
    let quiet = (super::fixture::FRAME_WAIT_S * INPUT_RATE) as usize;
    iq.extend(awgn(quiet, 0.01, 0x7a11));
    iq
}

#[test]
fn decodes_the_recorded_600_bps_channel() {
    let messages = assert_equivalent(&offair_then_quiet());
    let message = messages
        .iter()
        .find(|message| message.message_type == "acars")
        .expect("off air ACARS");
    assert!(message.crc_ok);
    assert_eq!(message.station.as_deref(), Some("HL8217"));
}

#[test]
fn matches_xng_on_noise() {
    assert_equivalent(&awgn(96_000, 0.3, 99));
}

fn continuous_bits(rate: u32, lead_frames: usize) -> Vec<u8> {
    let mut units: Vec<Vec<u8>> = (0..lead_frames * 6).map(|_| su::fill_su()).collect();
    units.extend(su::build_isu_chain(0xA1B2C3, 0x44, 1, 7, &acars_user()));
    frames_bits(rate, &units, 1)
}

fn noisy_msk(rate: u32, cfo: f64, es_n0_db: f64, seed: u64) -> Vec<Complex<f32>> {
    let mut iq = vec![Complex::new(0.0, 0.0); 24_000];
    iq.extend(modulate(
        &continuous_bits(rate, 2),
        f64::from(rate),
        INPUT_RATE,
        cfo,
        0.5,
    ));
    add_es_n0_noise(&mut iq, 0.25, INPUT_RATE / f64::from(rate), es_n0_db, seed);
    iq
}

fn has_adsc(messages: &[DataLinkMessage]) -> bool {
    messages
        .iter()
        .any(|message| message.crc_ok && message.text.as_deref() == Some(ADSC_TEXT))
}

#[test]
fn coherent_detection_decodes_below_the_discriminator_threshold() {
    for rate in [600, 1200] {
        let iq = noisy_msk(rate, 30.0, 3.5, 21);
        assert!(has_adsc(&ours(&iq)), "{rate} bit/s");
        assert!(!has_adsc(&reference(&iq)), "{rate} bit/s");
    }
}

#[test]
fn acquires_a_wide_frequency_offset() {
    for (rate, cfo) in [
        (600, -380.0),
        (600, 380.0),
        (600, 2_500.0),
        (1200, -2_900.0),
    ] {
        let iq = noisy_msk(rate, cfo, 12.0, 5);
        assert!(has_adsc(&ours(&iq)), "{rate} bit/s, {cfo} Hz");
        assert!(!has_adsc(&reference(&iq)), "{rate} bit/s, {cfo} Hz");
    }
}

fn through_channel_filter(iq: &[Complex<f32>]) -> Vec<Complex<f32>> {
    let mut filter = sdrmm_decoder::ChannelFilter::new(&super::channel_filter(), INPUT_RATE)
        .expect("channel filter");
    let mut out = Vec::new();
    filter.process(iq, &mut out);
    out
}

fn energy(iq: &[Complex<f32>]) -> f64 {
    iq.iter().map(|sample| f64::from(sample.norm_sqr())).sum()
}

#[test]
fn high_rate_acars_decodes_through_the_filter_at_the_pull_in_edge() {
    for cfo in [-2_950.0, 2_950.0] {
        let iq = modulate_oqpsk(&high_rate_bits(), oqpsk::CHANNEL_RATE_HR, cfo, 0.5);
        let mut filtered = through_channel_filter(&iq);
        let kept = energy(&filtered) / energy(&iq);
        assert!(kept > 0.99, "{cfo} Hz keeps {kept}");
        add_awgn(&mut filtered, 0.02, 0x5eed_0bad_cafe_0001);
        let messages = ours(&filtered);
        assert!(
            messages
                .iter()
                .any(|message| message.message_type == "acars" && message.crc_ok),
            "{cfo} Hz"
        );
    }
}

#[test]
fn flywheel_accepts_a_damaged_unique_word_after_a_frame() {
    let mut bits = continuous_bits(1200, 1);
    let second_uw = 160 + FRAME_BITS;
    for offset in [0, 5, 11, 19, 27] {
        bits[second_uw + offset] ^= 1;
    }
    let frames = |flywheel: bool| {
        let mut framer = Framer::new(1200, flywheel);
        bits.iter()
            .enumerate()
            .filter_map(|(index, &bit)| {
                framer.push(if bit == 1 { 1.0 } else { -1.0 }, bit, index as u64)
            })
            .count()
    };
    assert_eq!(frames(false), 3);
    assert_eq!(frames(true), 4);
}

#[test]
fn combined_detection_stays_silent_on_noise() {
    let mut iq = vec![Complex::new(0.0, 0.0); 48_000 * 20];
    add_es_n0_noise(&mut iq, 0.25, 40.0, 0.0, 3);
    assert!(ours(&iq).is_empty());
}

fn adsc_and_rejects(decoder: &mut AeroChannelDecoder, iq: &[Complex<f32>]) -> (bool, u32) {
    let mut events = Vec::new();
    let mut losses = Tally::default();
    for chunk in chunked(iq) {
        decoder.process(chunk, &mut events, &mut losses);
    }
    let messages: Vec<DataLinkMessage> = events.iter().map(to_message).collect();
    (has_adsc(&messages), losses.rejected())
}

fn env_or<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

#[test]
#[ignore = "measurement, prints a table"]
fn sensitivity_table() {
    let trials = env_or("AERO_TRIALS", 24u64);
    let points = env_or("AERO_POINTS", "1,2,3,4,5,6".to_owned());
    for rate in [600, 1200] {
        for es_n0 in points
            .split(',')
            .filter_map(|point| point.parse::<f64>().ok())
        {
            let (mut combined, mut ported, mut rejected) = (0, 0, 0);
            for trial in 0..trials {
                let iq = noisy_msk(rate, 30.0, es_n0, 1_000 + trial);
                let (found, lost) = adsc_and_rejects(&mut AeroChannelDecoder::new(), &iq);
                combined += u32::from(found);
                rejected += lost;
                let (found, _) =
                    adsc_and_rejects(&mut AeroChannelDecoder::discriminator_only(), &iq);
                ported += u32::from(found);
            }
            eprintln!(
                "{rate} bit/s Es/N0 {es_n0:>4.1} dB  combined {combined:>3}/{trials} rejected SUs {rejected:>4}  discriminator {ported:>3}/{trials}"
            );
        }
    }
}

fn noisy_high_rate(es_n0_db: f64, seed: u64) -> Vec<Complex<f32>> {
    let mut iq = modulate_oqpsk(&high_rate_bits(), oqpsk::CHANNEL_RATE_HR, 120.0, 0.5);
    let power = energy(&iq) / iq.len() as f64;
    add_es_n0_noise(
        &mut iq,
        power,
        INPUT_RATE / f64::from(oqpsk::BIT_RATE),
        es_n0_db,
        seed,
    );
    iq
}

#[test]
#[ignore = "measurement, prints a table"]
fn high_rate_sensitivity_table() {
    let trials = env_or("AERO_TRIALS", 24u64);
    let points = env_or("AERO_POINTS", "1,2,3,4,5,6".to_owned());
    for es_n0 in points
        .split(',')
        .filter_map(|point| point.parse::<f64>().ok())
    {
        let (mut found, mut rejected) = (0, 0);
        for trial in 0..trials {
            let iq = noisy_high_rate(es_n0, 2_000 + trial);
            let (decoded, lost) = adsc_and_rejects(&mut AeroChannelDecoder::new(), &iq);
            found += u32::from(decoded);
            rejected += lost;
        }
        eprintln!(
            "10500 bit/s Es/N0 {es_n0:>4.1} dB  decoded {found:>3}/{trials} rejected SUs {rejected:>4}"
        );
    }
}
