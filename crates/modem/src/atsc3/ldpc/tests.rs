use sdrmm_dsp::coding::fec::ldpc::QcLayout;
use sdrmm_modem_test_support::ber::rng::Rng;

use super::testkit::{awgn, clean, message, reference, seed};
use super::*;

fn every_code() -> impl Iterator<Item = &'static Code> {
    [FecFrame::Short, FecFrame::Long]
        .into_iter()
        .flat_map(|frame| {
            CodeRate::ALL
                .into_iter()
                .map(move |rate| Code::shared(rate, frame).expect("a code"))
        })
}

fn syndrome_weight(layout: &QcLayout, word: &[bool]) -> usize {
    let mut checks = vec![false; layout.layers() * layout.size()];
    for (check, variable) in layout.pairs() {
        checks[check] ^= word[variable];
    }
    checks.iter().filter(|&&check| check).count()
}

fn encoded(code: &Code, seed: u32, order: Order) -> (Vec<bool>, Vec<bool>) {
    let information = message(code.information(), seed);
    let mut word = vec![false; code.length()];
    code.encode(&information, order, &mut word)
        .expect("lengths");
    (information, word)
}

#[test]
fn structures_and_parity_parts_follow_tables_6_4_to_6_7() {
    let type_a = [
        (FecFrame::Long, CodeRate::R2_15, 5, 151),
        (FecFrame::Long, CodeRate::R3_15, 5, 139),
        (FecFrame::Long, CodeRate::R4_15, 5, 127),
        (FecFrame::Long, CodeRate::R5_15, 4, 116),
        (FecFrame::Long, CodeRate::R7_15, 3, 93),
        (FecFrame::Short, CodeRate::R2_15, 9, 30),
        (FecFrame::Short, CodeRate::R3_15, 3, 33),
        (FecFrame::Short, CodeRate::R4_15, 3, 30),
        (FecFrame::Short, CodeRate::R5_15, 2, 28),
    ];
    for (frame, rate, q1, q2) in type_a {
        let code = Code::shared(rate, frame).expect("a code");
        assert_eq!(code.structure(), Structure::A, "{} {frame:?}", rate.label());
        assert_eq!((code.first_layers(), code.second_layers()), (q1, q2));
    }
    let type_b_long = [108, 0, 84, 72, 60, 48, 36, 24];
    let type_b_short = [27, 24, 21, 18, 15, 12, 9, 6];
    for (index, rate) in CodeRate::ALL[4..].iter().enumerate() {
        for (frame, q) in [
            (FecFrame::Long, type_b_long[index]),
            (FecFrame::Short, type_b_short[index]),
        ] {
            let code = Code::shared(*rate, frame).expect("a code");
            if q == 0 {
                assert_eq!(code.structure(), Structure::A);
                continue;
            }
            assert_eq!(code.structure(), Structure::B, "{} {frame:?}", rate.label());
            assert_eq!((code.first_layers(), code.second_layers()), (q, 0));
        }
    }
}

#[test]
fn every_code_has_its_dimensions() {
    for code in every_code() {
        let layout = &code.circulants;
        assert_eq!(layout.variables(), code.length());
        assert_eq!(layout.layers() * GROUP, code.parity());
        assert_eq!(code.information(), code.rate().information(code.frame()));
    }
}

#[test]
fn encoder_matches_gr_atsc3_for_all_24_codes() {
    for code in every_code() {
        let reference = reference(code.rate(), code.frame());
        let mut information = message(
            code.information() - reference.bch.len(),
            seed(code.rate(), code.frame()),
        );
        information.extend_from_slice(&reference.bch);
        let mut word = vec![false; code.length()];
        code.encode(&information, Order::Codeword, &mut word)
            .expect("lengths");
        assert!(
            word[code.information()..] == reference.ldpc[..],
            "{} {:?}",
            code.rate().label(),
            code.frame()
        );
    }
}

#[test]
fn every_code_word_satisfies_the_decoder_checks() {
    for code in every_code() {
        let (_, word) = encoded(code, 7, Order::ParityInterleaved);
        assert_eq!(
            syndrome_weight(&code.circulants, &word),
            0,
            "{} {:?}",
            code.rate().label(),
            code.frame()
        );
        let mut broken = word;
        broken[code.length() - 1] ^= true;
        assert_ne!(syndrome_weight(&code.circulants, &broken), 0);
    }
}

#[test]
fn the_parity_interleaver_turns_one_order_into_the_other() {
    for code in every_code() {
        let (_, natural) = encoded(code, 3, Order::Codeword);
        let (_, interleaved) = encoded(code, 3, Order::ParityInterleaved);
        let k = code.information();
        if code.structure() == Structure::A {
            assert_eq!(natural, interleaved);
            continue;
        }
        let q = code.parity() / GROUP;
        for t in 0..q {
            for s in 0..GROUP {
                assert_eq!(interleaved[k + GROUP * t + s], natural[k + q * s + t]);
            }
        }
    }
}

#[test]
fn wrong_lengths_are_refused() {
    let code = Code::shared(CodeRate::R6_15, FecFrame::Short).expect("a code");
    let mut decoder = Decoder::new(code);
    let mut word = vec![false; code.length()];
    assert_eq!(
        code.encode(&[false; 3], Order::Codeword, &mut word),
        Err(LengthError {
            expected: code.information(),
            found: 3
        })
    );
    let mut information = vec![false; code.information()];
    assert!(
        decoder
            .decode(code, &[1.0; 10], Order::Codeword, &mut information)
            .is_err()
    );
}

#[test]
fn a_clean_word_takes_no_sweeps() {
    let mut decoder = Decoder::for_every_code().expect("codes");
    for code in every_code() {
        let (information, word) = encoded(code, 11, Order::Codeword);
        let mut decided = vec![false; code.information()];
        let outcome = decoder
            .decode(code, &clean(&word, 4.0), Order::Codeword, &mut decided)
            .expect("lengths");
        assert_eq!(
            outcome,
            Outcome {
                iterations: 0,
                converged: true
            }
        );
        assert_eq!(decided, information);
    }
}

/// Per-bit signal to noise ratios, in dB, half a dB above the lowest at which each code
/// decoded 20 BPSK words of 20. The thresholds sit within 0.2 dB of the published ones.
const SNR_DB: [(FecFrame, CodeRate, f64); 24] = [
    (FecFrame::Long, CodeRate::R2_15, -8.6),
    (FecFrame::Long, CodeRate::R3_15, -6.8),
    (FecFrame::Long, CodeRate::R4_15, -5.4),
    (FecFrame::Long, CodeRate::R5_15, -4.2),
    (FecFrame::Long, CodeRate::R6_15, -3.0),
    (FecFrame::Long, CodeRate::R7_15, -2.3),
    (FecFrame::Long, CodeRate::R8_15, -1.2),
    (FecFrame::Long, CodeRate::R9_15, -0.5),
    (FecFrame::Long, CodeRate::R10_15, 0.2),
    (FecFrame::Long, CodeRate::R11_15, 1.2),
    (FecFrame::Long, CodeRate::R12_15, 1.9),
    (FecFrame::Long, CodeRate::R13_15, 3.0),
    (FecFrame::Short, CodeRate::R2_15, -8.4),
    (FecFrame::Short, CodeRate::R3_15, -6.4),
    (FecFrame::Short, CodeRate::R4_15, -5.1),
    (FecFrame::Short, CodeRate::R5_15, -4.0),
    (FecFrame::Short, CodeRate::R6_15, -2.9),
    (FecFrame::Short, CodeRate::R7_15, -2.0),
    (FecFrame::Short, CodeRate::R8_15, -1.2),
    (FecFrame::Short, CodeRate::R9_15, -0.3),
    (FecFrame::Short, CodeRate::R10_15, 0.3),
    (FecFrame::Short, CodeRate::R11_15, 1.2),
    (FecFrame::Short, CodeRate::R12_15, 2.1),
    (FecFrame::Short, CodeRate::R13_15, 3.2),
];

#[test]
fn every_code_corrects_noise_near_its_threshold() {
    let mut decoder = Decoder::for_every_code().expect("codes");
    let mut rng = Rng::new(0xA7_5C);
    for (frame, rate, snr) in SNR_DB {
        let code = Code::shared(rate, frame).expect("a code");
        for order in [Order::Codeword, Order::ParityInterleaved] {
            let (information, word) = encoded(code, rate as u32 + 40, order);
            let llrs = awgn(&word, snr, &mut rng);
            let mut decided = vec![false; code.information()];
            let outcome = decoder
                .decode(code, &llrs, order, &mut decided)
                .expect("lengths");
            assert!(outcome.converged, "{} {frame:?} at {snr} dB", rate.label());
            assert!(outcome.iterations > 1);
            assert!(decided == information, "{} {frame:?}", rate.label());
        }
    }
}

#[test]
fn a_word_far_below_threshold_is_reported_unconverged() {
    let code = Code::shared(CodeRate::R13_15, FecFrame::Short).expect("a code");
    let mut decoder = Decoder::new(code);
    decoder.set_limit(8);
    let (_, word) = encoded(code, 5, Order::Codeword);
    let llrs = awgn(&word, -3.0, &mut Rng::new(9));
    let mut decided = vec![false; code.information()];
    let outcome = decoder
        .decode(code, &llrs, Order::Codeword, &mut decided)
        .expect("lengths");
    assert_eq!(
        outcome,
        Outcome {
            iterations: 9,
            converged: false
        }
    );
}

#[test]
fn shortened_and_punctured_bits_follow_the_llr_conventions() {
    let code = Code::shared(CodeRate::R3_15, FecFrame::Short).expect("a code");
    let mut information = vec![false; code.information()];
    for (bit, value) in information[..400].iter_mut().zip(message(400, 77)) {
        *bit = value;
    }
    let mut word = vec![false; code.length()];
    code.encode(&information, Order::Codeword, &mut word)
        .expect("lengths");
    let mut llrs = awgn(&word, 0.0, &mut Rng::new(31));
    llrs[400..code.information()].fill(KNOWN);
    llrs[code.length() - 6_000..].fill(0.0);
    let mut decided = vec![false; code.information()];
    let outcome = Decoder::new(code)
        .decode(code, &llrs, Order::Codeword, &mut decided)
        .expect("lengths");
    assert!(outcome.converged);
    assert_eq!(decided, information);
}

#[test]
fn moving_between_codes_allocates_nothing() {
    let mut decoder = Decoder::for_every_code().expect("codes");
    let words: Vec<_> = every_code()
        .map(|code| {
            let (information, word) = encoded(code, 13, Order::Codeword);
            let llrs = awgn(&word, 6.0, &mut Rng::new(code.length() as u64));
            (code, information, llrs, vec![false; code.information()])
        })
        .collect();
    let mut words = words;
    sdrmm_test_support::assert_no_alloc("atsc3 ldpc decode", || {
        for (code, _, llrs, decided) in &mut words {
            let outcome = decoder.decode(code, llrs, Order::Codeword, decided);
            assert!(outcome.is_ok_and(|outcome| outcome.converged));
        }
    });
    for (_, information, _, decided) in &words {
        assert_eq!(information, decided);
    }
}

fn throughput(rate: CodeRate, frame: FecFrame, snr: f64) -> (f64, f64) {
    let code = Code::shared(rate, frame).expect("a code");
    let mut decoder = Decoder::new(code);
    let mut rng = Rng::new(17);
    let words: Vec<_> = (0..16)
        .map(|seed| {
            let (_, word) = encoded(code, seed + 100, Order::ParityInterleaved);
            awgn(&word, snr, &mut rng)
        })
        .collect();
    let mut decided = vec![false; code.information()];
    let rounds = 8;
    let mut sweeps = 0;
    let start = std::time::Instant::now();
    for _ in 0..rounds {
        for llrs in &words {
            let outcome = decoder
                .decode(code, llrs, Order::ParityInterleaved, &mut decided)
                .expect("lengths");
            sweeps += outcome.iterations;
        }
    }
    let seconds = start.elapsed().as_secs_f64();
    let count = (rounds * words.len()) as f64;
    (
        count * code.information() as f64 / seconds / 1e6,
        sweeps as f64 / count,
    )
}

#[test]
#[ignore = "throughput, run with --release --ignored --nocapture"]
fn decode_throughput() {
    for (rate, frame, snrs) in [
        (CodeRate::R9_15, FecFrame::Long, [-0.5, 0.5, 3.0]),
        (CodeRate::R6_15, FecFrame::Short, [-2.9, -2.0, 0.0]),
    ] {
        for snr in snrs {
            let (rate_mbps, sweeps) = throughput(rate, frame, snr);
            println!(
                "{} {frame:?} at {snr} dB: {rate_mbps:.1} Mbit/s of information, {sweeps:.1} sweeps",
                rate.label()
            );
        }
    }
}
