use std::time::{Duration, Instant};

use num_complex::Complex;
use sdrmm_decoder::{
    ChannelCtx, ChannelFront, ChannelOutputs,
    broadcast::{BroadcastStatus, latest_status},
    create,
};
use sdrmm_decoder_test_support::{add_awgn, frequency_shift};
use sdrmm_wire::ChannelParams;

use super::{
    Receiver,
    layout::{BLOCKS, INPUT_RATE_HZ, Mode},
    synth::{FRAME_SAMPLES, Payload, Transmitter, logical, p1, pdu, station_pids},
};
use crate::hd_radio::{HdBand, HdRadioParams, frame::Shape, playout::PRIMER};

const MEDIA_WAIT: Duration = Duration::from_secs(10);

const FRAMES: usize = 12;
const CALL_SIGN: &str = "WXYZ";
const FACILITY: u32 = 54_321;
const LEAD_IN: usize = 12_345;

/// Three packets of the P1 frame `index`, each its own bytes.
fn packets(index: usize) -> Vec<Vec<u8>> {
    (0..3)
        .map(|j| {
            (0..90 + 7 * j)
                .map(|i| (index * 31 + j * 7 + i) as u8)
                .collect()
        })
        .collect()
}

fn p3_packets(frame: usize) -> Vec<Vec<u8>> {
    vec![(0..400).map(|i| (frame * 13 + i) as u8 ^ 0x5a).collect()]
}

/// `FRAMES` L1 frames of `mode` over an analog carrier with a tone, noise and an offset.
fn broadcast(mode: Mode, offset_hz: f64) -> Vec<Complex<f32>> {
    broadcast_of(mode, offset_hz, packets, 0.01)
}

fn broadcast_of(
    mode: Mode,
    offset_hz: f64,
    packets: fn(usize) -> Vec<Vec<u8>>,
    noise: f32,
) -> Vec<Complex<f32>> {
    let mut transmitter = Transmitter::new(mode);
    let mut iq = vec![Complex::new(0.0, 0.0); LEAD_IN];
    let pids = station_pids(CALL_SIGN, "US", FACILITY);
    let p3_shape = match mode {
        Mode::Ma1 => Shape::MA1_P3,
        Mode::Ma3 => Shape::MA3_P3,
    };
    for frame in 0..FRAMES {
        let payload = Payload {
            p1: std::array::from_fn(|block| {
                let index = frame * BLOCKS + block;
                p1(&packets(index), (index * 3) as u8 & 63)
            }),
            p3: logical(
                &pdu(&p3_packets(frame), frame as u8 & 63, p3_shape.pdu_bytes()),
                p3_shape,
            ),
            pids: [pids; BLOCKS],
        };
        transmitter.frame(&payload, &mut iq);
    }
    for (n, sample) in iq.iter_mut().enumerate() {
        let audio = 0.4 * (std::f64::consts::TAU * 1_234.0 * n as f64 / INPUT_RATE_HZ).sin();
        let analog = match mode {
            Mode::Ma1 => 1.0 + audio as f32,
            Mode::Ma3 => 1.0,
        };
        *sample += Complex::new(analog, 0.0);
    }
    let mut iq = frequency_shift(&iq, offset_hz, INPUT_RATE_HZ);
    add_awgn(&mut iq, noise, 7);
    iq
}

struct Heard {
    receiver: Receiver,
    p1: Vec<Vec<u8>>,
    p3: Vec<Vec<u8>>,
}

fn receive(iq: &[Complex<f32>]) -> Heard {
    let mut receiver = Receiver::new().expect("constellations");
    let mut heard = (Vec::new(), Vec::new());
    let mut rest = iq;
    let mut p3_frames = 0;
    while !rest.is_empty() {
        let (taken, block) = receiver.push(rest);
        rest = &rest[taken..];
        if block.is_some_and(|block| block.p1 == Some(true)) {
            heard
                .0
                .extend(receiver.frame.packets().map(|(_, packet)| packet.to_vec()));
        }
        if receiver.p3_ok != p3_frames {
            p3_frames = receiver.p3_ok;
            heard
                .1
                .extend(receiver.p3.packets().map(|(_, packet)| packet.to_vec()));
        }
    }
    Heard {
        receiver,
        p1: heard.0,
        p3: heard.1,
    }
}

/// Whether `heard` is a run of what was sent, in order.
fn in_order(heard: &[Vec<u8>], sent: &[Vec<u8>]) -> bool {
    sent.windows(heard.len()).any(|window| window == heard)
}

fn round_trip(mode: Mode, offset_hz: f64) {
    let iq = broadcast(mode, offset_hz);
    assert_eq!(iq.len(), LEAD_IN + FRAMES * FRAME_SAMPLES);
    let heard = receive(&iq);
    let receiver = &heard.receiver;
    assert!(receiver.locked(), "{mode:?} never locked");
    assert_eq!(receiver.mode(), mode);
    assert_eq!(receiver.station.call_sign.as_deref(), Some(CALL_SIGN));
    assert_eq!(receiver.station.country.as_deref(), Some("US"));
    assert_eq!(receiver.station.facility_id, Some(FACILITY));
    assert_eq!(
        receiver.station.frames_bad, 0,
        "{mode:?} PIDS frames failed"
    );
    let sent: Vec<Vec<u8>> = (0..FRAMES * BLOCKS).flat_map(packets).collect();
    assert!(
        receiver.p1_ok >= 24,
        "{mode:?} decoded {} P1 frames",
        receiver.p1_ok
    );
    assert_eq!(receiver.p1_bad, 0);
    assert_eq!(heard.p1.len(), 3 * receiver.p1_ok as usize);
    assert!(in_order(&heard.p1, &sent), "{mode:?} P1 packets differ");
    let sent: Vec<Vec<u8>> = (0..FRAMES).flat_map(p3_packets).collect();
    assert!(
        receiver.p3_ok >= 2,
        "{mode:?} decoded {} P3 frames",
        receiver.p3_ok
    );
    assert_eq!(receiver.p3_bad, 0);
    assert!(in_order(&heard.p3, &sent), "{mode:?} P3 packets differ");
    assert!(
        receiver.bit_error_rate() < 0.01,
        "BER {}",
        receiver.bit_error_rate()
    );
    assert!(receiver.mer_db() > 15.0, "MER {}", receiver.mer_db());
    assert!(
        (receiver.offset_hz() - offset_hz).abs() < 2.0,
        "offset {}",
        receiver.offset_hz()
    );
}

#[test]
fn a_hybrid_station_names_itself_and_carries_its_packets() {
    round_trip(Mode::Ma1, 0.0);
}

#[test]
fn an_all_digital_station_names_itself_and_carries_its_packets() {
    round_trip(Mode::Ma3, 0.0);
}

/// An all digital station sends P3 15 dB under its primary sidebands (NRSC-5 1012s), so noise
/// P1 shrugs off leaves P3 near its limit, as off air.
#[test]
fn weak_p3_sidebands_still_carry_p3() {
    let heard = receive(&broadcast_of(Mode::Ma3, 0.0, packets, 0.1));
    let receiver = &heard.receiver;
    let p3_mer = receiver.p3_mer_db().expect("P3 is sent");
    assert!((9.0..13.0).contains(&p3_mer), "P3 MER {p3_mer}");
    assert!(
        receiver.mer_db() > p3_mer + 10.0,
        "MER {}",
        receiver.mer_db()
    );
    assert!(
        receiver.p3_ok >= 2 && receiver.p3_bad == 0,
        "P3 {}/{}",
        receiver.p3_ok,
        receiver.p3_bad
    );
    let sent: Vec<Vec<u8>> = (0..FRAMES).flat_map(p3_packets).collect();
    assert_eq!(heard.p3.len(), receiver.p3_ok as usize);
    assert!(in_order(&heard.p3, &sent), "P3 packets differ");
}

#[test]
fn p3_lost_to_noise_leaves_p1_and_its_error_rate_clean() {
    let heard = receive(&broadcast_of(Mode::Ma3, 0.0, packets, 0.18));
    let receiver = &heard.receiver;
    assert!(receiver.p3_bad > 0, "this noise should sink P3");
    assert!(receiver.p3_mer_db().is_some_and(|mer| mer < 7.0));
    assert!(
        receiver.p1_ok >= 16 && receiver.p1_bad == 0,
        "P1 {}/{}",
        receiver.p1_ok,
        receiver.p1_bad
    );
    assert!(
        receiver.bit_error_rate() < 0.02,
        "BER {}",
        receiver.bit_error_rate()
    );
}

#[test]
fn a_locked_receiver_decodes_without_allocating() {
    let iq = broadcast(Mode::Ma3, 0.0);
    let (warm, rest) = iq.split_at(iq.len() - FRAME_SAMPLES);
    let mut receiver = receive(warm).receiver;
    assert!(receiver.locked());
    let before = receiver.p1_ok;
    sdrmm_test_support::assert_no_alloc("an AM frame", || {
        let mut rest = rest;
        while !rest.is_empty() {
            let (taken, _) = receiver.push(rest);
            rest = &rest[taken..];
        }
    });
    assert!(receiver.p1_ok > before);
}

#[test]
fn a_station_tuned_off_by_a_few_subcarriers_is_still_heard() {
    round_trip(Mode::Ma1, 523.0);
}

/// Interleaved 16-bit little-endian IQ.
fn iq16(bytes: &[u8]) -> Vec<Complex<f32>> {
    let rail = |pair: [u8; 2]| f32::from(i16::from_le_bytes(pair)) / 32_768.0;
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&[i0, i1, q0, q1]| Complex::new(rail([i0, i1]), rail([q0, q1])))
        .collect()
}

/// What a capture at the AM rate brings, read from 16-bit interleaved IQ.
fn capture(path: &str) -> Heard {
    receive(&iq16(&std::fs::read(path).expect("the capture")))
}

#[test]
#[ignore = "needs SDRMM_HD_AM_CS16, a gr-nrsc5 MA1 capture at 46 511.72 Hz"]
fn a_gr_nrsc5_hybrid_capture_names_its_station() {
    let path = std::env::var("SDRMM_HD_AM_CS16").expect("SDRMM_HD_AM_CS16");
    let heard = capture(&path);
    let receiver = &heard.receiver;
    eprintln!(
        "call sign {:?}, PIDS {}/{}, P1 {}/{}, P3 {}/{}, BER {}, MER {}, packets {}",
        receiver.station.call_sign.as_deref(),
        receiver.station.frames_ok,
        receiver.station.frames_bad,
        receiver.p1_ok,
        receiver.p1_bad,
        receiver.p3_ok,
        receiver.p3_bad,
        receiver.bit_error_rate(),
        receiver.mer_db(),
        heard.p1.len(),
    );
    assert_eq!(receiver.mode(), Mode::Ma1);
    assert!(receiver.station.call_sign.as_deref().is_some());
    assert!(receiver.p1_ok > 0 && !heard.p1.is_empty());
}

fn take(out: &mut ChannelOutputs, pcm: &mut Vec<f32>, status: &mut Option<BroadcastStatus>) {
    pcm.extend_from_slice(&out.audio_pcm);
    if let Some(latest) = latest_status(out) {
        *status = Some(latest);
    }
    out.reset();
}

/// Runs `iq` sampled at `rate` through an AM HD Radio channel until `frames` audio frames
/// played or the wait ran out.
fn play(iq: &[Complex<f32>], rate: f64, frames: u32) -> (BroadcastStatus, Vec<f32>) {
    let params = HdRadioParams {
        band: HdBand::Am,
        service: None,
    };
    let params = ChannelParams::new("hd_radio", &params).expect("hd radio settings");
    let settings = sdrmm_decoder_test_support::settings(params);
    let mut front = ChannelFront::new(&settings.params, rate, 0.0).expect("front");
    let mut channel = create(ChannelCtx::at(INPUT_RATE_HZ), &settings).expect("builds");
    let mut filtered = Vec::new();
    let mut out = ChannelOutputs::default();
    let (mut pcm, mut status) = (Vec::new(), None);
    for block in iq.chunks(4_096) {
        front.process(block, &mut filtered);
        channel.process(&filtered, &mut out);
        take(&mut out, &mut pcm, &mut status);
    }
    let silence = vec![Complex::default(); 4_096];
    let started = Instant::now();
    while started.elapsed() < MEDIA_WAIT {
        channel.process(&silence, &mut out);
        take(&mut out, &mut pcm, &mut status);
        if status
            .as_ref()
            .is_some_and(|status| status.audio_frames_ok + status.audio_frames_bad >= frames)
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    (status.expect("a broadcast status"), pcm)
}

fn silent_packets(_: usize) -> Vec<Vec<u8>> {
    vec![PRIMER.to_vec(); 4]
}

#[test]
fn an_am_channel_plays_its_hdc_audio_and_names_the_station() {
    let iq = broadcast_of(Mode::Ma1, 210.0, silent_packets, 0.01);
    let (status, _) = play(&iq, INPUT_RATE_HZ, 64);
    assert!(status.locked);
    assert_eq!(status.transmission_mode_label.as_deref(), Some("MA1"));
    assert_eq!(status.code_rate.as_deref(), Some("5/12"));
    assert_eq!(status.ensemble_label.as_deref(), Some(CALL_SIGN));
    assert_eq!(status.audio_error, None);
    assert_eq!(status.audio_frames_bad, 0);
    assert!(
        status.audio_frames_ok >= 64,
        "{} frames",
        status.audio_frames_ok
    );
    assert!(status.frames_ok >= 24 && status.frames_bad == 0);
    assert!(
        status.extra["p3_mer_db"]
            .as_f64()
            .is_some_and(|mer| mer > 15.0)
    );
}

#[test]
fn the_band_follows_where_the_signal_sits() {
    let mut params = HdRadioParams::default();
    let mut signal = sdrmm_wire::IdentSignal {
        frequency_hz: 820_000.0,
        ..sdrmm_wire::IdentSignal::default()
    };
    assert_eq!(super::super::hd_radio_tune(&signal, &mut params), 0.0);
    assert_eq!(params.band, HdBand::Am);
    signal.frequency_hz = 98_100_000.0;
    super::super::hd_radio_tune(&signal, &mut params);
    assert_eq!(params.band, HdBand::Fm);
}

/// 16-bit stereo PCM samples of a WAV file as IQ.
fn wav(path: &str) -> Vec<Complex<f32>> {
    let bytes = std::fs::read(path).expect("the capture");
    let data = bytes
        .windows(4)
        .position(|window| window == b"data")
        .expect("a data chunk")
        + 8;
    iq16(&bytes[data..])
}

#[test]
#[ignore = "needs SDRMM_HD_AM_WAV, an off-air MA3 capture as a 48 kHz IQ WAV"]
fn an_off_air_all_digital_station_plays() {
    let path = std::env::var("SDRMM_HD_AM_WAV").expect("SDRMM_HD_AM_WAV");
    let (status, pcm) = play(&wav(&path), 48_000.0, 32);
    eprintln!(
        "{:?} {:?} MER {} P3 MER {:?} BER {:?} frames {}/{} audio {}/{} {:?} {} samples",
        status.ensemble_label,
        status.transmission_mode_label,
        status.snr_db,
        status.extra.get("p3_mer_db"),
        status.bit_error_rate,
        status.frames_ok,
        status.frames_bad,
        status.audio_frames_ok,
        status.audio_frames_bad,
        status.audio_error,
        pcm.len(),
    );
    assert!(status.locked);
    assert!(status.ensemble_label.is_some());
    assert!(status.audio_frames_ok > 0);
}
