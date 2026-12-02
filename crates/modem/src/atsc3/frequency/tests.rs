use num_complex::Complex32;
use sdrmm_test_support::assert_no_alloc;

use super::*;

const FFTS: [FftSize; 3] = [FftSize::K8, FftSize::K16, FftSize::K32];

fn fixture(name: &str) -> String {
    let path = format!(
        "{}/../../fixtures/atsc3/frame/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn fnv1a64(values: &[u32]) -> u64 {
    values
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .fold(0xCBF2_9CE4_8422_2325, |h, byte| {
            (h ^ u64::from(byte)).wrapping_mul(0x0100_0000_01B3)
        })
}

#[test]
fn sequences_are_permutations() {
    for fft in FFTS {
        let interleaver = FrequencyInterleaver::new(fft);
        for cells in [fft.points() * 3 / 4, fft.points() * 4 / 5 + 1, 100] {
            for symbol in [0, 1, 2, 7, 1000] {
                let mut h = vec![0; cells];
                interleaver.sequence(symbol, &mut h).unwrap();
                h.sort_unstable();
                assert!(
                    h.iter().enumerate().all(|(i, &v)| v as usize == i),
                    "{fft:?} {cells} {symbol}"
                );
            }
        }
    }
}

#[test]
fn sequence_starts_with_the_reset_generators() {
    let interleaver = FrequencyInterleaver::new(FftSize::K8);
    let mut h = vec![0; 4307];
    interleaver.sequence(0, &mut h).unwrap();
    assert_eq!(h[..8], [4095, 4063, 4087, 3071, 3999, 4051, 3061, 959]);
}

#[test]
fn symbol_offsets_change_every_pair() {
    for fft in FFTS {
        let interleaver = FrequencyInterleaver::new(fft);
        let sequence = |symbol| {
            let mut h = vec![0; 5000];
            interleaver.sequence(symbol, &mut h).unwrap();
            h
        };
        let pair_shares = fft == FftSize::K32;
        assert_eq!(sequence(2) == sequence(3), pair_shares, "{fft:?}");
        assert_ne!(sequence(1), sequence(3), "{fft:?}");
        assert_eq!(
            interleaver.offsets.len(),
            (1 << fft.points().trailing_zeros()) - 1
        );
    }
}

#[test]
fn interleaving_matches_gr_atsc3() {
    for name in ["8k_sp6_2", "16k_sp6_4_tr", "32k_sp8_2_tr", "8k_sp32_4_tr"] {
        let text = fixture(&format!("interleave_{name}.txt"));
        let fft = match &name[..2] {
            "8k" => FftSize::K8,
            "16" => FftSize::K16,
            _ => FftSize::K32,
        };
        let interleaver = FrequencyInterleaver::new(fft);
        for line in text.lines() {
            let fields: Vec<&str> = line.split(' ').collect();
            let symbol: usize = fields[0].parse().unwrap();
            let cells: usize = fields[1].parse().unwrap();
            let ramp: Vec<u32> = (0..cells as u32).collect();
            let mut out = vec![0; cells];
            interleaver.interleave(symbol, &ramp, &mut out).unwrap();
            assert_eq!(
                format!("{:016x}", fnv1a64(&out)),
                fields[2],
                "{name} symbol {symbol}"
            );
            let head: Vec<String> = out[..8].iter().map(u32::to_string).collect();
            assert_eq!(head, fields[3..], "{name} symbol {symbol}");
        }
    }
}

#[test]
fn deinterleave_undoes_interleave_with_its_csi_lane() {
    for fft in FFTS {
        let interleaver = FrequencyInterleaver::new(fft);
        let cells = fft.points() * 3 / 4 + 7;
        let input: Vec<Complex32> = (0..cells)
            .map(|i| Complex32::new(i as f32, -(i as f32)))
            .collect();
        let csi: Vec<f32> = (0..cells).map(|i| i as f32 * 0.5).collect();
        for symbol in 0..4 {
            let mut carried = vec![Complex32::ZERO; cells];
            let mut carried_csi = vec![0.0; cells];
            interleaver
                .interleave(symbol, &input, &mut carried)
                .unwrap();
            interleaver
                .interleave(symbol, &csi, &mut carried_csi)
                .unwrap();
            let mut back = vec![Complex32::ZERO; cells];
            let mut back_csi = vec![0.0; cells];
            assert_no_alloc("atsc3 frequency deinterleave", || {
                interleaver
                    .deinterleave_with_csi(symbol, &carried, &carried_csi, &mut back, &mut back_csi)
                    .unwrap();
            });
            assert_eq!(back, input, "{fft:?} {symbol}");
            assert_eq!(back_csi, csi, "{fft:?} {symbol}");
            let mut plain = vec![Complex32::ZERO; cells];
            interleaver
                .deinterleave(symbol, &carried, &mut plain)
                .unwrap();
            assert_eq!(plain, input);
        }
    }
}

#[test]
fn rejects_mismatched_buffers() {
    let interleaver = FrequencyInterleaver::new(FftSize::K8);
    let mut out = [0u8; 9000];
    assert_eq!(
        interleaver.interleave(0, &[0u8; 9000], &mut out),
        Err(InterleaveError::Cells {
            cells: 9000,
            max: 8192
        })
    );
    assert_eq!(
        interleaver.deinterleave(0, &[0u8; 10], &mut out[..11]),
        Err(InterleaveError::Length {
            expected: 10,
            got: 11
        })
    );
}

/// Run with `--ignored --nocapture` in release to see the cell rate.
#[test]
#[ignore = "timing"]
fn deinterleave_throughput() {
    for fft in FFTS {
        let interleaver = FrequencyInterleaver::new(fft);
        let cells = fft.points() * 4 / 5;
        let input = vec![Complex32::new(1.0, 0.0); cells];
        let csi = vec![1.0; cells];
        let mut out = vec![Complex32::ZERO; cells];
        let mut out_csi = vec![0.0; cells];
        let rounds = 2_000_000 / cells.max(1) + 1;
        let start = std::time::Instant::now();
        for symbol in 0..rounds {
            interleaver
                .deinterleave_with_csi(symbol, &input, &csi, &mut out, &mut out_csi)
                .unwrap();
        }
        let rate = (rounds * cells) as f64 / start.elapsed().as_secs_f64();
        println!("{fft:?}: {:.1} Mcells/s", rate / 1e6);
    }
}
