//! Busy channels, long bursts and the hunt's noise floor, ported from xng's `busy_traffic`,
//! `long_burst` and `noise_floor` tests (MIT, Kevin Elliott and the xng contributors).

use std::collections::BTreeSet;

use super::*;

const SNR_DB: f64 = 30.0;

/// Fixed-seed Gaussian noise (xorshift64 and Box-Muller).
struct Awgn(u64);

impl Awgn {
    fn uniform(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 11) as f64 + 0.5) / (1u64 << 53) as f64
    }

    fn next(&mut self) -> f32 {
        let (a, b) = (self.uniform(), self.uniform());
        ((-2.0 * a.ln()).sqrt() * (std::f64::consts::TAU * b).cos()) as f32
    }
}

fn header(ground: u32, aircraft: u32) -> Vec<u8> {
    let mut f = encode_address(AddressType::GroundIcao, ground, false, false).to_vec();
    f.extend(encode_address(AddressType::Aircraft, aircraft, false, true));
    f.push(0x03);
    f
}

fn busy_text(seq: usize) -> String {
    format!("CH0 SEQ {seq:04} POSN 4737.2N 12218.1W AT 120000Z")
}

fn busy_frame(seq: usize) -> Vec<u8> {
    let mut f = header(0x10A234, 0xA0_0000);
    f.push(0xFF);
    f.extend(sdrmm_aviation::acars::block::build(
        '2',
        "N700XG",
        None,
        "H1",
        '3',
        Some(&format!("M{:02}A", seq % 100)),
        Some("XG0700"),
        &busy_text(seq),
        false,
    ));
    f
}

/// The noise amplitude, per component of uniform noise, for `snr_db` in the channel.
fn amplitude_for(reference: &[Complex<f32>], fs: f64, snr_db: f64) -> f32 {
    let power = reference
        .iter()
        .map(|c| f64::from(c.norm_sqr()))
        .sum::<f64>()
        / reference.len() as f64;
    (1.5 * power * fs / (demod::SYMBOL_RATE * 10f64.powf(snr_db / 10.0))).sqrt() as f32
}

fn is(f: &Vdl2Frame, frame: &[u8]) -> bool {
    f.avlc.raw.len() == frame.len() + 2 && f.avlc.raw.starts_with(frame)
}

/// Back-to-back bursts 5 ms apart, strong and weak in turn. A false lock on a burst's
/// decaying tail can pass the header FEC and a miscorrection; trusting its length would skip
/// the real bursts inside it.
#[test]
fn a_busy_channel_decodes_every_burst() {
    const BURSTS: usize = 300;
    const GAP: usize = 500;
    const AMPS: [f32; 2] = [0.4, 0.1];
    const SIGMA: f32 = 0.005;
    let mut clean = vec![Complex::default(); 2_000];
    for seq in 0..BURSTS {
        clean.extend(burst_iq_shaped(
            &[busy_frame(seq)],
            RATE,
            0.0,
            AMPS[seq % 2],
        ));
        clean.extend(std::iter::repeat_n(Complex::default(), GAP));
    }
    clean.extend(std::iter::repeat_n(
        Complex::default(),
        (RATE * 0.5) as usize,
    ));
    for seed in [8u64, 9, 12] {
        let mut noise = Awgn(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let iq: Vec<_> = clean
            .iter()
            .map(|s| s + Complex::new(noise.next() * SIGMA, noise.next() * SIGMA))
            .collect();
        let mut decoder = Vdl2Decoder::new(RATE);
        let mut frames = Vec::new();
        for chunk in iq.chunks(8192) {
            decoder.process(chunk, &mut frames);
        }
        let got: BTreeSet<_> = frames
            .iter()
            .filter_map(|f| f.acars.as_ref().map(|a| a.core.text.clone()))
            .collect();
        let missing: Vec<_> = (0..BURSTS)
            .filter(|&s| !got.contains(&busy_text(s)))
            .collect();
        assert!(missing.is_empty(), "seed {seed}: lost bursts {missing:?}");
    }
}

fn long_frame(info_len: usize) -> Vec<u8> {
    let mut f = header(0x10A234, 0x800F5C);
    f.push(0xFF);
    f.extend((0..info_len).map(|i| (i as u8).wrapping_mul(173).wrapping_add(7)));
    f
}

/// A lone burst with `lead` samples of noise before it and `tail` after, fed in `chunk`s:
/// whether the frame comes back whole, and the samples fed by then.
fn lone_burst(
    frame: &[u8],
    snr_db: f64,
    seed: u64,
    (lead, tail, chunk): (usize, usize, usize),
) -> Option<usize> {
    const FS: f64 = 100_000.0;
    let burst = burst_iq_shaped(std::slice::from_ref(&frame.to_vec()), FS, 0.0, 0.5);
    let amp = amplitude_for(&burst, FS, snr_db);
    let mut iq = vec![Complex::default(); lead];
    iq.extend_from_slice(&burst);
    iq.resize(iq.len() + tail, Complex::default());
    Noise(seed).add(&mut iq, amp);
    let mut decoder = Vdl2Decoder::new(FS);
    let mut frames = Vec::new();
    let mut fed = 0;
    for c in iq.chunks(chunk) {
        fed += c.len();
        decoder.process(c, &mut frames);
        if frames.iter().any(|f| is(f, frame)) {
            return Some(fed);
        }
    }
    None
}

/// N1, the longest AVLC information field, is 8312 bits by default, and a burst may carry
/// more than one frame: a real header can declare thousands of bits.
#[test]
fn n1_and_half_n1_bursts_decode_clean_and_noisy() {
    for (info_len, tl_bits) in [(1009, 8311), (601, 4998)] {
        let frame = long_frame(info_len);
        assert_eq!(avlc::build(std::slice::from_ref(&frame)).len(), tl_bits);
        for snr in [30.0, 20.0] {
            for seed in [1u64, 2, 3] {
                let seed = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
                assert!(
                    lone_burst(&frame, snr, seed, (20_000, 150_000, 2_730)).is_some(),
                    "TL {tl_bits} missed at {snr} dB, seed {seed}"
                );
            }
        }
    }
}

/// A decoder that starts cold on noise emits a strong burst as soon as it ends, not after
/// false locks on the open gate have run their course.
#[test]
fn a_burst_after_a_cold_start_is_not_held_back() {
    const LEAD: usize = 20_000;
    let frame = aoa_frame();
    let burst_len = burst_iq_shaped(std::slice::from_ref(&frame), 100_000.0, 0.0, 0.5).len();
    let late: Vec<_> = (0..40u64)
        .filter_map(|t| {
            let seed = 0x9e37_79b9_7f4a_7c15u64.wrapping_mul(t + 1) | 1;
            let fed = lone_burst(&frame, SNR_DB, seed, (LEAD, 100_000, 2_730));
            let late = fed.map(|f| f as i64 - (LEAD + burst_len) as i64);
            late.is_none_or(|l| l > 3_000).then_some((t, late))
        })
        .collect();
    assert!(late.is_empty(), "missed or late: {late:?}");
}

fn occupancy_frame(i: u32) -> Vec<u8> {
    let mut f = header(0x10A234, 0x80_0000 + i);
    f.extend((0..32u8).map(|b| b.wrapping_mul(37).wrapping_add(i as u8)));
    f
}

/// `continuous` samples of back-to-back bursts from the first sample, then `post` bursts
/// each after `gap` samples of idle noise: the post bursts that did not decode.
fn occupancy_trial(continuous: usize, post: usize, gap: usize) -> Vec<usize> {
    const FS: f64 = 100_000.0;
    let mut frames: Vec<Vec<u8>> = Vec::new();
    let mut iq = Vec::new();
    let add = |frames: &mut Vec<Vec<u8>>, iq: &mut Vec<Complex<f32>>| {
        let frame = occupancy_frame(frames.len() as u32);
        iq.extend(burst_iq_shaped(std::slice::from_ref(&frame), FS, 0.0, 0.5));
        frames.push(frame);
    };
    while iq.len() < continuous {
        add(&mut frames, &mut iq);
    }
    let pre = frames.len();
    for _ in 0..post {
        iq.resize(iq.len() + gap, Complex::default());
        add(&mut frames, &mut iq);
    }
    iq.resize(iq.len() + 30_000, Complex::default());
    let amp = amplitude_for(&burst_iq_shaped(&frames[..1], FS, 0.0, 0.5), FS, SNR_DB);
    Noise(0x0dd1_5eed_c0ff_ee01).add(&mut iq, amp);
    let mut decoder = Vdl2Decoder::new(FS);
    let mut out = Vec::new();
    for c in iq.chunks(2_730) {
        decoder.process(c, &mut out);
    }
    (pre..frames.len())
        .filter(|&i| !out.iter().any(|f| f.avlc.raw.starts_with(&frames[i])))
        .collect()
}

/// A capture that opens mid-transmission: every burst after the first idle gap decodes.
#[test]
fn a_floor_seeded_on_signal_recovers_at_the_first_gap() {
    assert_eq!(occupancy_trial(10_000, 8, 2_000), Vec::<usize>::new());
}

/// Three seconds of bursts with no idle at all must not leave the floor on signal.
#[test]
fn the_floor_survives_long_continuous_signal() {
    assert_eq!(occupancy_trial(300_000, 8, 2_000), Vec::<usize>::new());
}

/// A stream that opens on a burst decodes it however the input is chunked.
#[test]
fn a_burst_at_the_stream_start_decodes_for_any_chunking() {
    const FS: f64 = 105_000.0;
    let frame = aoa_frame();
    let lead_in = (6.0 * FS / demod::SYMBOL_RATE).round() as usize;
    let mut iq = burst_iq_shaped(std::slice::from_ref(&frame), FS, 0.0, 0.5).split_off(lead_in);
    let amp = amplitude_for(&iq, FS, SNR_DB);
    iq.resize(iq.len() + 20_000, Complex::default());
    Noise(0x5eed_5747_a770_0001).add(&mut iq, amp);
    let missed: Vec<_> = [64, 256, 512, 1024, 2048, 4096, iq.len()]
        .into_iter()
        .filter(|&chunk| {
            let mut decoder = Vdl2Decoder::new(FS);
            let mut out = Vec::new();
            for c in iq.chunks(chunk) {
                decoder.process(c, &mut out);
            }
            !out.iter().any(|f| is(f, &frame))
        })
        .collect();
    assert!(
        missed.is_empty(),
        "first burst lost at chunk sizes {missed:?}"
    );
}
