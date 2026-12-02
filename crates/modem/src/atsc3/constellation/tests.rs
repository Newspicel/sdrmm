use sdrmm_test_support::assert_no_alloc;

use super::*;
use crate::atsc3::FecFrame;

const MODULATIONS: [Modulation; 6] = [
    Modulation::Qpsk,
    Modulation::Qam16,
    Modulation::Qam64,
    Modulation::Qam256,
    Modulation::Qam1024,
    Modulation::Qam4096,
];

/// gr-atsc3 cells per code rate: every point of QPSK to 256QAM by label, then for 1024 and
/// 4096QAM the real part sweeping the odd label bits and the imaginary part sweeping the even.
const ORACLE_POINTS: &[u8] = include_bytes!("../../../../../fixtures/atsc3/bicm/points.f32");

/// gr-atsc3's full 1024 and 4096QAM per code rate, in units of 1e-4, FNV-1a hashed.
const ORACLE_NUC1D: &[u8] = include_bytes!("../../../../../fixtures/atsc3/bicm/nuc1d.u64");

fn all() -> impl Iterator<Item = Constellation> {
    MODULATIONS.into_iter().flat_map(|m| {
        CodeRate::ALL
            .into_iter()
            .map(move |r| Constellation::new(m, r))
    })
}

fn floats(bytes: &[u8]) -> Vec<f32> {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(f32::from_le_bytes)
        .collect()
}

/// A word whose bits on one axis, sign first, are `value` and whose other axis is zero.
fn axis_word(value: usize, bits: usize, first: usize) -> u16 {
    let half = bits / 2;
    (0..half).fold(0, |w, n| {
        w | ((value >> (half - 1 - n) & 1) << (bits - 1 - (2 * n + first))) as u16
    })
}

fn close(a: f32, b: f32, what: &str) {
    assert!((a - b).abs() <= 1e-6, "{what}: {a} vs {b}");
}

#[test]
fn points_match_gr_atsc3() {
    let oracle = floats(ORACLE_POINTS);
    let mut at = 0;
    for rate in CodeRate::ALL {
        for m in &MODULATIONS[..4] {
            let c = Constellation::new(*m, rate);
            for (label, p) in c.points().iter().enumerate() {
                let what = format!("{} {} {label}", m.label(), rate.label());
                close(p.re, oracle[at], &what);
                close(p.im, oracle[at + 1], &what);
                at += 2;
            }
        }
        for m in [Modulation::Qam1024, Modulation::Qam4096] {
            let c = Constellation::new(m, rate);
            let side = 1 << (m.bits() / 2);
            for (first, part) in [(1, 0), (0, 1)] {
                for value in 0..side {
                    let p = c.point(axis_word(value, m.bits(), first));
                    let what = format!("{} {} axis {first} {value}", m.label(), rate.label());
                    close([p.re, p.im][part], oracle[at], &what);
                    at += 1;
                }
            }
        }
    }
    assert_eq!(at, oracle.len());
}

#[test]
fn every_1d_point_matches_gr_atsc3() {
    let digests: Vec<u64> = ORACLE_NUC1D
        .as_chunks::<8>()
        .0
        .iter()
        .copied()
        .map(u64::from_le_bytes)
        .collect();
    let mut expected = digests.iter();
    for rate in CodeRate::ALL {
        for m in [Modulation::Qam1024, Modulation::Qam4096] {
            let hash = Constellation::new(m, rate).points().iter().fold(
                0xcbf2_9ce4_8422_2325_u64,
                |h, p| {
                    let units = [(p.re * 1e4).round() as i32, (p.im * 1e4).round() as i32];
                    units
                        .iter()
                        .flat_map(|u| u.to_le_bytes())
                        .fold(h, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
                },
            );
            assert_eq!(
                Some(&hash),
                expected.next(),
                "{} {}",
                m.label(),
                rate.label()
            );
        }
    }
}

#[test]
fn the_6_3_4_examples_map_as_written() {
    let c = Constellation::new(Modulation::Qam16, CodeRate::R6_15);
    assert_eq!(c.point(0b1100), Complex::new(-0.5115, -1.2092));
    let c = Constellation::new(Modulation::Qam1024, CodeRate::R6_15);
    assert_eq!(c.point(0b00_1001_1100), Complex::new(0.7196, 0.1295));
    let qpsk = Constellation::new(Modulation::Qpsk, CodeRate::R2_15);
    let s = FRAC_1_SQRT_2;
    assert_eq!(
        qpsk.points(),
        [
            Complex::new(s, s),
            Complex::new(-s, s),
            Complex::new(s, -s),
            Complex::new(-s, -s)
        ]
    );
}

#[test]
fn every_constellation_has_unit_power() {
    for c in all() {
        let power = c.points().iter().map(Complex::norm_sqr).sum::<f32>() / c.points().len() as f32;
        assert!(
            (power - 1.0).abs() < 1e-3,
            "{} {}: {power}",
            c.modulation().label(),
            c.rate().label()
        );
    }
}

fn exhaustive(c: &Constellation, y: Complex<f32>) -> Vec<f32> {
    let bits = c.bits();
    let mut zero = vec![f32::INFINITY; bits];
    let mut one = vec![f32::INFINITY; bits];
    for (label, p) in c.points().iter().enumerate() {
        let d = (y - p).norm_sqr();
        for k in 0..bits {
            let side = if label >> (bits - 1 - k) & 1 == 1 {
                &mut one[k]
            } else {
                &mut zero[k]
            };
            *side = side.min(d);
        }
    }
    zero.iter().zip(&one).map(|(z, o)| o - z).collect()
}

fn probes() -> impl Iterator<Item = Complex<f32>> {
    (0..400).map(|i| {
        let t = i as f32;
        Complex::new((t * 0.618).sin() * 1.8, (t * 1.303).cos() * 1.7)
    })
}

#[test]
fn soft_bits_equal_a_search_over_every_point() {
    for c in all() {
        let extra = c.points().iter().map(|p| p * 1.0001);
        for y in probes().chain(extra) {
            let fast = c.soft(y, 1.0);
            let slow = exhaustive(&c, y);
            for (k, (&f, &s)) in fast.iter().zip(&slow).enumerate() {
                assert!(
                    (f - s).abs() <= 1e-5 * s.abs().max(1.0),
                    "{} {} bit {k} at {y}: {f} vs {s}",
                    c.modulation().label(),
                    c.rate().label()
                );
            }
            assert!(fast[c.bits()..].iter().all(|&v| v == 0.0));
        }
    }
}

#[test]
fn nearest_is_the_closest_point() {
    for c in all() {
        for y in probes() {
            let label = c.nearest(y);
            let best = c
                .points()
                .iter()
                .map(|p| (y - p).norm_sqr())
                .fold(f32::INFINITY, f32::min);
            assert!(
                (y - c.point(label)).norm_sqr() <= best + 1e-6,
                "{} {} at {y}",
                c.modulation().label(),
                c.rate().label()
            );
        }
        for label in 0..c.points().len() as u16 {
            let p = c.point(label);
            assert_eq!(c.nearest_point(p), p);
        }
    }
}

#[test]
fn clean_cells_demap_to_their_bits() {
    for c in all() {
        let bits = c.bits();
        for label in 0..c.points().len() as u16 {
            let llrs = c.soft(c.point(label), 10.0);
            for (k, &llr) in llrs.iter().enumerate().take(bits) {
                let one = label >> (bits - 1 - k) & 1 == 1;
                assert!(
                    llr != 0.0 || c.points().iter().filter(|&&p| p == c.point(label)).count() > 1,
                    "{} {} {label} bit {k}",
                    c.modulation().label(),
                    c.rate().label()
                );
                assert!(llr <= 0.0 || !one);
                assert!(llr >= 0.0 || one);
            }
        }
    }
}

#[test]
fn qpsk_soft_bits_have_the_closed_form() {
    let c = Constellation::new(Modulation::Qpsk, CodeRate::R8_15);
    let y = Complex::new(0.3, -0.45);
    let llrs = c.soft(y, 2.0);
    let scale = 4.0 * FRAC_1_SQRT_2 * 2.0;
    assert!((llrs[0] - scale * y.im).abs() < 1e-6);
    assert!((llrs[1] - scale * y.re).abs() < 1e-6);
}

#[test]
fn unusable_cells_are_erasures() {
    let c = Constellation::new(Modulation::Qam256, CodeRate::R10_15);
    assert_eq!(c.soft(Complex::new(f32::NAN, 0.2), 4.0), [0.0; MAX_BITS]);
    assert_eq!(
        c.soft(Complex::new(0.1, 0.2), f32::INFINITY),
        [0.0; MAX_BITS]
    );
    assert_eq!(c.soft(Complex::new(0.1, 0.2), 0.0), [0.0; MAX_BITS]);
}

#[test]
fn map_then_soft_frame_recovers_the_code_word() {
    for (frame, m, rate) in [
        (FecFrame::Long, Modulation::Qam4096, CodeRate::R13_15),
        (FecFrame::Short, Modulation::Qam256, CodeRate::R12_15),
        (FecFrame::Long, Modulation::Qpsk, CodeRate::R4_15),
    ] {
        let interleaver = BitInterleaver::new(frame, rate, m).unwrap();
        let c = Constellation::new(m, rate);
        assert!(distinct(&c));
        let codeword: Vec<bool> = (0..frame.bits())
            .map(|i| (i * 7 + i / 5) % 3 == 0)
            .collect();
        let mut sent = vec![false; frame.bits()];
        interleaver.interleave(&codeword, &mut sent).unwrap();
        let mut cells = vec![Complex::default(); interleaver.cells()];
        c.map(&sent, &mut cells).unwrap();
        let mut llrs = vec![0.0; frame.bits()];
        let precisions = vec![3.0; cells.len()];
        assert_no_alloc("soft_frame", || {
            c.soft_frame(&cells, 3.0, &interleaver, &mut llrs).unwrap();
        });
        let decided: Vec<bool> = llrs.iter().map(|&l| l < 0.0).collect();
        assert_eq!(decided, codeword, "{} {}", m.label(), rate.label());
        let mut weighted = vec![0.0; frame.bits()];
        c.soft_frame_weighted(&cells, &precisions, &interleaver, &mut weighted)
            .unwrap();
        assert_eq!(weighted, llrs);
        let mut ordered = vec![0.0; frame.bits()];
        c.soft_cells(&cells, 3.0, &mut ordered).unwrap();
        let mut deinterleaved = vec![0.0; frame.bits()];
        interleaver
            .deinterleave(&ordered, &mut deinterleaved)
            .unwrap();
        assert_eq!(deinterleaved, llrs);
    }
}

fn distinct(c: &Constellation) -> bool {
    let points = c.points();
    points
        .iter()
        .enumerate()
        .all(|(i, p)| points[..i].iter().all(|q| q != p))
}

#[test]
fn frame_shapes_are_checked() {
    let interleaver =
        BitInterleaver::new(FecFrame::Short, CodeRate::R5_15, Modulation::Qam16).unwrap();
    let c = Constellation::new(Modulation::Qam64, CodeRate::R5_15);
    let mut llrs = vec![0.0; 16_200];
    let cells = vec![Complex::default(); 4050];
    assert_eq!(
        c.soft_frame(&cells[..2700], 1.0, &interleaver, &mut llrs),
        Err(ConstellationError::Modulation)
    );
    let c = Constellation::new(Modulation::Qam16, CodeRate::R5_15);
    assert_eq!(
        c.soft_frame(&[Complex::default(); 10], 1.0, &interleaver, &mut llrs),
        Err(ConstellationError::Length {
            expected: 4050,
            got: 10
        })
    );
    assert_eq!(
        c.soft_frame_weighted(&cells, &[1.0; 3], &interleaver, &mut llrs),
        Err(ConstellationError::Length {
            expected: 4050,
            got: 3
        })
    );
    assert!(c.map(&[true; 5], &mut [Complex::default(); 2]).is_err());
}

#[test]
fn shared_constellations_are_built_once() {
    let a = Constellation::shared(Modulation::Qam1024, CodeRate::R9_15);
    let b = Constellation::shared(Modulation::Qam1024, CodeRate::R9_15);
    assert!(Arc::ptr_eq(&a, &b));
    assert_eq!(*a, Constellation::new(Modulation::Qam1024, CodeRate::R9_15));
}
