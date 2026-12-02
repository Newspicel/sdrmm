use num_complex::Complex32;
use sdrmm_test_support::assert_no_alloc;

use super::*;
use crate::atsc3::{FftSize, GuardInterval};

fn fixture(name: &str) -> Vec<Complex32> {
    let path = format!(
        "{}/../../fixtures/atsc3/frame/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    bytes
        .as_chunks::<8>()
        .0
        .iter()
        .map(|c| {
            let f = |at: usize| f32::from_le_bytes([c[at], c[at + 1], c[at + 2], c[at + 3]]);
            Complex32::new(f(0), f(4))
        })
        .collect()
}

fn signalling(min_time_to_next: u8, bsr_coefficient: u8, preamble_structure: u8) -> Signalling {
    Signalling {
        ea_wake_up: 0,
        min_time_to_next,
        system_bandwidth: SystemBandwidth::Mhz6,
        bsr_coefficient,
        preamble_structure,
    }
}

fn synthesize(version: Version, coefficient: u8, fields: Signalling) -> Vec<Complex32> {
    let mut synth = Synthesizer::new(version, coefficient).unwrap();
    let mut out = vec![Complex32::ZERO; synth.len()];
    synth.synthesize(&fields, &mut out).unwrap();
    out
}

fn nmse_db(ours: &[Complex32], reference: &[Complex32]) -> f32 {
    let error: f32 = ours
        .iter()
        .zip(reference)
        .map(|(a, b)| (a - b).norm_sqr())
        .sum();
    let power: f32 = reference.iter().map(Complex32::norm_sqr).sum();
    10.0 * (error / power).log10()
}

/// A repeatable Gaussian source for the channel tests.
struct Noise(u64);

impl Noise {
    fn uniform(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 40) as f32 + 0.5) / (1u64 << 24) as f32
    }

    fn gaussian(&mut self, sigma: f32) -> Complex32 {
        let radius = sigma * (-self.uniform().ln()).sqrt();
        let angle = std::f32::consts::TAU * self.uniform();
        Complex32::from_polar(radius, angle)
    }
}

#[test]
fn shifts_follow_tables_b_1_1_and_b_1_3() {
    let four: Vec<u16> = (0..16).map(|b| relative_shift(b, 4)).collect();
    assert_eq!(
        four,
        [
            64, 192, 448, 320, 960, 832, 576, 704, 1984, 1856, 1600, 1728, 1088, 1216, 1472, 1344
        ]
    );
    let three: Vec<u16> = (0..8).map(|b| relative_shift(b, 3)).collect();
    assert_eq!(three, [128, 384, 896, 640, 1920, 1664, 1152, 1408]);
    for count in 1..=10 {
        for bits in 0..1u16 << count {
            assert_eq!(
                shift_bits(relative_shift(bits, count), count),
                bits,
                "{count} {bits}"
            );
        }
    }
    assert_eq!(advance(2000, 100), 52);
}

#[test]
fn fields_follow_tables_6_2_to_6_5() {
    let times: Vec<Option<u32>> = [0, 7, 8, 15, 16, 23, 24, 30, 31]
        .map(min_time_to_next_ms)
        .into();
    let ms = |t: u32| Some(t);
    assert_eq!(
        times,
        [
            ms(50),
            ms(400),
            ms(500),
            ms(1_200),
            ms(1_300),
            ms(2_700),
            ms(2_900),
            ms(5_300),
            None
        ]
    );
    let fields = Signalling {
        ea_wake_up: 2,
        min_time_to_next: 17,
        system_bandwidth: SystemBandwidth::Mhz8,
        bsr_coefficient: 80,
        preamble_structure: 159,
    };
    assert_eq!(fields.words().unwrap(), [0b1100_0110, 80, 159]);
    assert_eq!(
        Signalling::from_words(fields.words().unwrap()).unwrap(),
        fields
    );
    assert_eq!(fields.sample_rate_hz(), 36_864_000);
    let reserved = |words| Signalling::from_words(words).unwrap_err();
    assert_eq!(
        reserved([31 << 2, 0, 0]),
        BootstrapError::Field {
            field: "min_time_to_next",
            value: 31
        }
    );
    assert_eq!(
        reserved([0, 81, 0]),
        BootstrapError::Field {
            field: "bsr_coefficient",
            value: 81
        }
    );
    assert_eq!(
        reserved([0, 0, 160]),
        BootstrapError::Field {
            field: "preamble_structure",
            value: 160
        }
    );
}

#[test]
fn preamble_structure_follows_table_h_1_1() {
    for value in 0..=255u8 {
        let structure = PreambleStructure::from_signalled(value);
        assert_eq!(structure.is_some(), value < 160);
        if let Some(structure) = structure {
            assert_eq!(structure.signalled(), Some(value));
        }
    }
    let first = PreambleStructure::from_signalled(0).unwrap();
    assert_eq!(
        (
            first.config.fft,
            first.config.guard,
            first.config.dx,
            first.l1_basic_mode
        ),
        (FftSize::K8, GuardInterval::G192, 16, 1)
    );
    let oracle = PreambleStructure::from_signalled(20).unwrap();
    assert_eq!(
        (
            oracle.config.fft,
            oracle.config.guard,
            oracle.config.dx,
            oracle.l1_basic_mode
        ),
        (FftSize::K8, GuardInterval::G1024, 3, 1)
    );
    let last = PreambleStructure::from_signalled(159).unwrap();
    assert_eq!(
        (
            last.config.fft,
            last.config.guard,
            last.config.dx,
            last.l1_basic_mode
        ),
        (FftSize::K32, GuardInterval::G4864, 3, 5)
    );
}

#[test]
fn synthesis_matches_gr_atsc3_at_6_144_ms() {
    for (name, minor, fields) in [
        ("bootstrap_minor0_6m144.cf32", 0, signalling(1, 2, 20)),
        ("bootstrap_minor3_6m144.cf32", 3, signalling(24, 2, 159)),
    ] {
        let reference = fixture(name);
        let ours = synthesize(Version { major: 0, minor }, 0, fields);
        assert_eq!(ours.len(), reference.len());
        let worst = ours
            .iter()
            .zip(&reference)
            .map(|(a, b)| (a - b).norm())
            .fold(0.0, f32::max);
        assert!(worst < 2e-5, "{name}: {worst}");
    }
}

#[test]
fn direct_synthesis_matches_gr_atsc3_resampled_to_6_912_ms() {
    let reference = fixture("bootstrap_minor0_6m912.cf32");
    let ours = synthesize(Version::ATSC3, 2, signalling(1, 2, 20));
    assert_eq!(ours.len(), reference.len());
    let nmse = nmse_db(&ours, &reference);
    assert!(nmse < -35.0, "{nmse} dB");
}

#[test]
fn decodes_gr_atsc3_bootstraps() {
    for (name, minor, coefficient, fields) in [
        ("bootstrap_minor0_6m144.cf32", 0, 0, signalling(1, 2, 20)),
        ("bootstrap_minor3_6m144.cf32", 3, 0, signalling(24, 2, 159)),
        ("bootstrap_minor0_6m912.cf32", 0, 2, signalling(1, 2, 20)),
    ] {
        let mut detector = ShiftDetector::new(Version { major: 0, minor }, coefficient).unwrap();
        let decoded = detector.decode(&fixture(name)).unwrap();
        assert_eq!(decoded.signalling, fields, "{name}");
        let inverted: Vec<bool> = decoded.shifts.iter().map(|s| s.inverted).collect();
        assert_eq!(inverted, [false, false, true], "{name}");
        assert!(decoded.shifts.iter().all(|s| s.confidence > 0.9), "{name}");
    }
}

#[test]
fn decodes_through_noise_multipath_timing_and_carrier_offset() {
    let mut noise = Noise(0x9E37_79B9_7F4A_7C15);
    let taps = [
        (0, Complex32::new(1.0, 0.0)),
        (17, Complex32::new(0.0, 0.6)),
        (60, Complex32::new(-0.3, 0.2)),
    ];
    for coefficient in [0, 1, 2, 5, 8, 80] {
        let rate = sample_rate(coefficient);
        let mut synth = Synthesizer::new(Version::ATSC3, coefficient).unwrap();
        let mut detector = ShiftDetector::new(Version::ATSC3, coefficient).unwrap();
        for trial in 0..8u8 {
            let fields = Signalling {
                ea_wake_up: trial % 4,
                min_time_to_next: (trial * 7 + coefficient) % 31,
                system_bandwidth: SystemBandwidth::ALL[usize::from(trial % 3)],
                bsr_coefficient: (trial * 13 + coefficient) % 81,
                preamble_structure: (u16::from(trial) * 37 + u16::from(coefficient)) as u8 % 160,
            };
            let mut clean = vec![Complex32::ZERO; synth.len()];
            synth.synthesize(&fields, &mut clean).unwrap();
            let early = 13;
            let received: Vec<Complex32> = (0..clean.len())
                .map(|m| {
                    let echo: Complex32 = taps
                        .iter()
                        .filter_map(|&(delay, gain)| {
                            (m + early)
                                .checked_sub(delay + early * 2)
                                .map(|i| clean[i] * gain)
                        })
                        .sum();
                    let turn = std::f32::consts::TAU * 150.0 * m as f32 / rate;
                    echo * Complex32::from_polar(1.0, turn) + noise.gaussian(1.0)
                })
                .collect();
            let decoded = detector.decode(&received).unwrap();
            assert_eq!(
                decoded.signalling, fields,
                "bsr {coefficient} trial {trial}"
            );
        }
    }
}

fn sample_rate(coefficient: u8) -> f32 {
    crate::atsc3::frame::sample_rate_hz(coefficient) as f32
}

#[test]
fn works_in_place_without_allocating() {
    let fields = signalling(3, 2, 77);
    let mut synth = Synthesizer::new(Version::ATSC3, 2).unwrap();
    let mut detector = ShiftDetector::new(Version::ATSC3, 2).unwrap();
    let mut out = vec![Complex32::ZERO; synth.len()];
    synth.synthesize(&fields, &mut out).unwrap();
    detector.decode(&out).unwrap();
    assert_no_alloc("atsc3 bootstrap synthesize", || {
        synth.synthesize(&fields, &mut out).unwrap();
    });
    let mut decoded = None;
    assert_no_alloc("atsc3 bootstrap decode", || {
        decoded = Some(detector.decode(&out).unwrap());
    });
    assert_eq!(decoded.map(|d| d.signalling), Some(fields));
}

#[test]
fn rejects_what_the_standard_does_not_define() {
    assert_eq!(
        Synthesizer::new(Version::ATSC3, 81).err(),
        Some(BootstrapError::Coefficient(81))
    );
    let future = Version { major: 1, minor: 0 };
    assert_eq!(
        ShiftDetector::new(future, 0).err(),
        Some(BootstrapError::Version(future))
    );
    assert_eq!(Version { major: 0, minor: 8 }.seed(), None);
    let mut detector = ShiftDetector::new(Version::ATSC3, 0).unwrap();
    let symbol = vec![Complex32::ZERO; SYMBOL];
    assert_eq!(
        detector.push(2, &symbol, 8),
        Err(BootstrapError::Order {
            expected: 0,
            got: 2
        })
    );
    assert_eq!(
        detector.push(0, &symbol[1..], 8),
        Err(BootstrapError::Length {
            expected: SYMBOL,
            got: SYMBOL - 1
        })
    );
    let mut synth = Synthesizer::new(Version::ATSC3, 0).unwrap();
    let mut short = vec![Complex32::ZERO; 4 * SYMBOL - 1];
    assert!(matches!(
        synth.synthesize(&signalling(0, 0, 0), &mut short),
        Err(BootstrapError::Length { .. })
    ));
}

/// Run with `--ignored --nocapture` in release to see the rates.
#[test]
#[ignore = "timing"]
fn throughput() {
    let fields = signalling(3, 2, 77);
    for coefficient in [0, 2, 8] {
        let mut synth = Synthesizer::new(Version::ATSC3, coefficient).unwrap();
        let mut detector = ShiftDetector::new(Version::ATSC3, coefficient).unwrap();
        let mut out = vec![Complex32::ZERO; synth.len()];
        let rounds = 500;
        let start = std::time::Instant::now();
        for _ in 0..rounds {
            synth.synthesize(&fields, &mut out).unwrap();
        }
        let synth_us = start.elapsed().as_secs_f64() * 1e6 / f64::from(rounds);
        let start = std::time::Instant::now();
        for _ in 0..rounds {
            detector.decode(&out).unwrap();
        }
        let decode_us = start.elapsed().as_secs_f64() * 1e6 / f64::from(rounds);
        println!(
            "bsr {coefficient}: synthesize {synth_us:.0} us, decode {decode_us:.0} us per bootstrap"
        );
    }
}
