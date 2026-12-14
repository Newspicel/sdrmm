use num_complex::Complex;

use super::frame::{header, read_header};
use super::*;
use crate::mimo::Mat;

type Sample = Complex<f32>;

struct Dice(u64);

impl Dice {
    fn unit(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1_u64 << 24) as f32
    }

    fn noise(&mut self, level: f32) -> Sample {
        let part = |dice: &mut Self| (0..6).map(|_| dice.unit() - 0.5).sum::<f32>() * 1.414;
        Sample::new(part(self), part(self)) * level
    }
}

fn message(len: usize) -> Vec<u8> {
    (0..len).map(|index| (index * 37 + 11) as u8).collect()
}

fn sent(payload: &[u8], mode: Mode) -> [Vec<Sample>; STREAMS] {
    let mut out = [Vec::new(), Vec::new()];
    Modulator::new()
        .burst(payload, mode, &mut out)
        .expect("a burst");
    out
}

struct Air {
    channel: Mat,
    noise: f32,
    offset_hz: f64,
    lead: usize,
}

impl Air {
    fn carry(&self, streams: &[Vec<Sample>; STREAMS]) -> Vec<Vec<Sample>> {
        let mut dice = Dice(0x9E37_79B9_7F4A_7C15);
        let len = self.lead + streams[0].len() + 400;
        (0..self.channel.rows())
            .map(|antenna| {
                (0..len)
                    .map(|n| {
                        let turn = std::f64::consts::TAU * self.offset_hz / RATE_HZ * n as f64;
                        let spin = Sample::new(turn.cos() as f32, turn.sin() as f32);
                        let signal: Sample = n
                            .checked_sub(self.lead)
                            .filter(|&at| at < streams[0].len())
                            .map_or(Sample::new(0.0, 0.0), |at| {
                                (0..STREAMS)
                                    .map(|stream| {
                                        self.channel[(antenna, stream)] * streams[stream][at]
                                    })
                                    .sum()
                            });
                        signal * spin + dice.noise(self.noise)
                    })
                    .collect()
            })
            .collect()
    }
}

#[derive(Debug, PartialEq)]
struct Got {
    payload: Option<Vec<u8>>,
    mode: Mode,
    offset_hz: f64,
    snr_db: [f32; STREAMS],
    channel: Mat,
    condition_db: f32,
    rank: usize,
}

fn receive(lanes: &[Vec<Sample>], chunk: usize) -> (Vec<Got>, Tally) {
    let mut rx = Demodulator::new(lanes.len()).expect("a receiver");
    let mut got = Vec::new();
    let mut at = 0;
    while at < lanes[0].len() {
        let end = (at + chunk).min(lanes[0].len());
        let views: Vec<&[Sample]> = lanes.iter().map(|lane| &lane[at..end]).collect();
        rx.push(&views, &mut |burst| {
            got.push(Got {
                payload: burst.payload.map(<[u8]>::to_vec),
                mode: burst.mode,
                offset_hz: burst.offset_hz,
                snr_db: burst.snr_db,
                channel: burst.channel,
                condition_db: burst.condition_db,
                rank: burst.rank,
            });
        });
        at = end;
    }
    (got, rx.tally())
}

fn square() -> Mat {
    Mat::from_rows([
        [Complex::new(0.9, 0.1), Complex::new(-0.3, 0.6)],
        [Complex::new(0.2, -0.7), Complex::new(-0.8, -0.4)],
    ])
}

const MULTIPLEX: Mode = Mode {
    mapping: Mapping::Multiplex,
    order: Order::Qpsk,
};
const DIVERSITY: Mode = Mode {
    mapping: Mapping::Diversity,
    order: Order::Qpsk,
};

#[test]
fn two_streams_come_apart_through_noise_and_an_offset() {
    let payload = message(300);
    let air = Air {
        channel: square(),
        noise: 0.006,
        offset_hz: 830.0,
        lead: 1_234,
    };
    let (got, tally) = receive(&air.carry(&sent(&payload, MULTIPLEX)), 777);
    assert_eq!(got.len(), 1, "{tally:?}");
    let burst = &got[0];
    assert_eq!(burst.payload.as_deref(), Some(payload.as_slice()));
    assert_eq!(burst.mode, MULTIPLEX);
    assert!(
        (burst.offset_hz - 830.0).abs() < 30.0,
        "{}",
        burst.offset_hz
    );
    assert_eq!(burst.rank, 2);
    assert!(burst.condition_db < 10.0, "{}", burst.condition_db);
    assert!(
        burst.snr_db.iter().all(|&snr| snr > 12.0),
        "{:?}",
        burst.snr_db
    );
    let turned = burst.channel[(0, 0)] / square()[(0, 0)];
    for antenna in 0..2 {
        for stream in 0..2 {
            let found = burst.channel[(antenna, stream)] / turned;
            assert!(
                (found - square()[(antenna, stream)]).norm() < 0.1,
                "{found}"
            );
        }
    }
    assert_eq!(tally.decoded, 1);
    assert_eq!(tally.failed, 0);
}

#[test]
fn sixteen_qam_over_three_antennas_carries_the_longest_payload() {
    let payload = message(MAX_PAYLOAD);
    let mode = Mode {
        mapping: Mapping::Multiplex,
        order: Order::Qam16,
    };
    let channel = Mat::from_rows([
        [Complex::new(0.9, 0.1), Complex::new(-0.3, 0.6)],
        [Complex::new(0.2, -0.7), Complex::new(0.8, 0.4)],
        [Complex::new(-0.5, 0.3), Complex::new(0.1, -0.9)],
    ]);
    let air = Air {
        channel,
        noise: 0.003,
        offset_hz: -410.0,
        lead: 90,
    };
    let (got, _) = receive(&air.carry(&sent(&payload, mode)), 5_000);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].payload.as_deref(), Some(payload.as_slice()));
    assert_eq!(got[0].mode, mode);
}

#[test]
fn diversity_needs_one_antenna_and_survives_a_channel_two_streams_do_not() {
    let payload = message(64);
    let one = Complex::new(1.0, 0.0);
    let single = Air {
        channel: Mat::from_rows([[Complex::new(0.4, 0.2), Complex::new(0.0, -0.9)]]),
        noise: 0.004,
        offset_hz: 120.0,
        lead: 500,
    };
    let (got, _) = receive(&single.carry(&sent(&payload, DIVERSITY)), 1_000);
    assert_eq!(got[0].payload.as_deref(), Some(payload.as_slice()));

    let twin = Air {
        channel: Mat::from_rows([[one, one], [one, one]]),
        noise: 0.004,
        offset_hz: 0.0,
        lead: 500,
    };
    let (got, _) = receive(&twin.carry(&sent(&payload, DIVERSITY)), 1_000);
    assert_eq!(got[0].payload.as_deref(), Some(payload.as_slice()));
    assert_eq!(got[0].rank, 1);
    let (got, tally) = receive(&twin.carry(&sent(&payload, MULTIPLEX)), 1_000);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].payload, None);
    assert!(got[0].condition_db > 20.0);
    assert_eq!((tally.decoded, tally.failed), (0, 1));
}

#[test]
fn bursts_one_after_another_all_come_in() {
    let air = Air {
        channel: square(),
        noise: 0.002,
        offset_hz: 0.0,
        lead: 300,
    };
    let mut lanes = air.carry(&sent(b"first", MULTIPLEX));
    for (lane, more) in lanes
        .iter_mut()
        .zip(air.carry(&sent(b"second burst", DIVERSITY)))
    {
        lane.extend(more);
    }
    let (got, tally) = receive(&lanes, 333);
    let payloads: Vec<_> = got.iter().map(|burst| burst.payload.clone()).collect();
    assert_eq!(
        payloads,
        [Some(b"first".to_vec()), Some(b"second burst".to_vec())]
    );
    assert_eq!(tally.decoded, 2);
}

#[test]
fn noise_and_silence_hold_no_burst() {
    let mut dice = Dice(7);
    let noise: Vec<Sample> = (0..20_000).map(|_| dice.noise(0.1)).collect();
    let (got, tally) = receive(
        &[noise.clone(), noise.iter().rev().copied().collect()],
        4_000,
    );
    assert!(got.is_empty());
    assert_eq!(tally.decoded + tally.failed, 0);
    let (got, tally) = receive(&[vec![Sample::new(0.0, 0.0); 9_000]], 512);
    assert!(got.is_empty());
    assert_eq!(tally, Tally::default());
}

#[test]
fn a_narrow_signal_repeats_like_a_training_and_is_no_burst() {
    let mut dice = Dice(11);
    let narrow = |dice: &mut Dice| -> Vec<Sample> {
        let mut held = Sample::new(0.0, 0.0);
        (0..4_000_000)
            .map(|_| {
                held = held * 0.98 + dice.noise(0.1);
                held + dice.noise(0.02)
            })
            .collect()
    };
    let lanes = [narrow(&mut dice), narrow(&mut dice)];
    let (got, tally) = receive(&lanes, 4_096);
    assert!(tally.detected > 1_000, "{tally:?}");
    assert!(got.is_empty(), "{} bursts", got.len());
    assert_eq!(tally.decoded + tally.failed, 0);
}

#[test]
fn a_carrier_leak_at_the_centre_is_no_training() {
    let mut dice = Dice(5);
    let leak = |dice: &mut Dice| -> Vec<Sample> {
        (0..30_000)
            .map(|_| Sample::new(0.04, -0.03) + dice.noise(0.004))
            .collect()
    };
    let (got, tally) = receive(&[leak(&mut dice), leak(&mut dice)], 4_096);
    assert!(got.is_empty());
    assert_eq!(tally, Tally::default());
}

#[test]
fn a_burst_behind_a_stray_tone_reads_its_own_offset() {
    const OFFSET_HZ: f64 = 40.0;
    let payload = message(600);
    let air = Air {
        channel: square(),
        noise: 0.000_2,
        offset_hz: OFFSET_HZ,
        lead: 900,
    };
    let wander = (300.0, 0.01, 200);
    let neighbour = (RATE_HZ / 16.0 * 3.0 + 700.0, 0.02, 0);
    for ((stray_hz, level, into), ahead) in [(wander, 57), (wander, 77), (neighbour, 57)] {
        let mut lanes = air.carry(&sent(&payload, DIVERSITY));
        for lane in &mut lanes {
            let stray = lane.iter_mut().enumerate().take(air.lead + into);
            for (n, sample) in stray.skip(air.lead - ahead) {
                let turn = std::f64::consts::TAU * stray_hz / RATE_HZ * n as f64;
                *sample += Sample::new(turn.cos() as f32, turn.sin() as f32) * level;
            }
        }
        let (got, tally) = receive(&lanes, 4_096);
        assert_eq!(got.len(), 1, "{stray_hz} Hz, {ahead} ahead: {tally:?}");
        assert!(
            (got[0].offset_hz - OFFSET_HZ).abs() < 10.0,
            "{stray_hz} Hz, {ahead} ahead: read {} Hz",
            got[0].offset_hz
        );
        assert_eq!(got[0].payload.as_deref(), Some(&payload[..]));
    }
}

#[test]
fn a_burst_has_the_length_it_says_and_a_level_that_leaves_headroom() {
    for (mode, len) in [(MULTIPLEX, 1), (DIVERSITY, 77), (MULTIPLEX, MAX_PAYLOAD)] {
        let streams = sent(&message(len), mode);
        assert_eq!(streams[0].len(), Modulator::burst_len(mode, len));
        assert_eq!(streams[0].len(), streams[1].len());
        let power: f32 =
            streams[0].iter().map(Complex::norm_sqr).sum::<f32>() / streams[0].len() as f32;
        assert!((power.sqrt() - 0.2).abs() < 0.03, "{}", power.sqrt());
    }
    let mut out = [Vec::new(), Vec::new()];
    let mut tx = Modulator::new();
    assert_eq!(
        tx.burst(&[], MULTIPLEX, &mut out),
        Err(LinkError::Length(0))
    );
    assert_eq!(
        tx.burst(&message(MAX_PAYLOAD + 1), MULTIPLEX, &mut out),
        Err(LinkError::Length(MAX_PAYLOAD + 1))
    );
    assert!(out[0].is_empty());
    assert!(Demodulator::new(0).is_err() && Demodulator::new(MAX_ANTENNAS + 1).is_err());
}

#[test]
fn a_header_says_what_follows_and_a_damaged_one_says_nothing() {
    for mode in [MULTIPLEX, DIVERSITY] {
        for len in [1, 500, MAX_PAYLOAD] {
            assert_eq!(read_header(&header(mode, len)), Some((mode, len)));
        }
    }
    let mut bits = header(MULTIPLEX, 40);
    bits[9] ^= true;
    assert_eq!(read_header(&bits), None);
    assert!((MULTIPLEX.bit_rate() - 150_000.0).abs() < 1.0);
    assert!((DIVERSITY.bit_rate() - 75_000.0).abs() < 1.0);
}
