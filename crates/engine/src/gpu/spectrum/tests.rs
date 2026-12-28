use std::sync::Arc;

use num_complex::Complex;
use sdrmm_dsp::PowerAverage;

use super::{Batch, Context, Transfer};

fn tone(len: usize) -> Vec<Complex<f32>> {
    sdrmm_decoder_test_support::complex_noise(0x2545_F491, 0.005, len)
        .into_iter()
        .enumerate()
        .map(|(n, hiss)| {
            let phase = 0.37 * n as f32;
            Complex::new(phase.cos(), phase.sin()) * 0.5 + hiss
        })
        .collect()
}

fn cpu_db(samples: &[Complex<f32>], size: usize, hop: usize, count: usize) -> Vec<f32> {
    let mut cpu = crate::spectrum::cpu_analyzer(size);
    let mut average = PowerAverage::new(size);
    for t in 0..count {
        cpu.accumulate(&samples[t * hop..t * hop + size], &mut average);
    }
    let mut db = vec![0.0; size];
    average.take_db(&mut db);
    db
}

/// Within 0.1 dB, or within what `f32` rounding of the full-scale tone leaves in an empty bin.
fn agree(gpu: f32, cpu: f32) -> bool {
    let amplitude = |db: f32| 10f32.powf(db / 20.0);
    (gpu - cpu).abs() < 0.1 || (amplitude(gpu) - amplitude(cpu)).abs() < f32::EPSILON / 2.0
}

#[test]
fn only_a_bin_at_the_rounding_floor_may_differ_by_more() {
    assert!(agree(-117.075_806, -117.207_59));
    assert!(!agree(-90.0, -90.2));
    assert!(!agree(-6.0, -6.2));
}

#[test]
#[ignore = "requires a GPU adapter"]
fn staged_and_direct_uploads_match_the_cpu() {
    let context = Arc::new(Context::new_for_test().expect("GPU adapter"));
    let transfers: &[Transfer] = if context.unified() {
        &[Transfer::Staged, Transfer::Direct]
    } else {
        &[Transfer::Staged]
    };
    for &transfer in transfers {
        for (size, chunk) in [(1024, 8), (65_536, 4), (262_144, 2)] {
            let hop = size / 2 + 5;
            let count = chunk - 1;
            let samples = tone((count - 1) * hop + size);
            let mut batch = Batch::with_transfer(context.clone(), size, chunk, transfer).unwrap();
            let mut db = vec![0.0; size];
            for _ in 0..5 {
                batch.add(&samples, hop, count).unwrap();
            }
            batch.take_db(5 * count as u32, &mut db).unwrap();
            let want = cpu_db(&samples, size, hop, count);
            for (bin, (gpu, cpu)) in db.iter().zip(&want).enumerate() {
                assert!(
                    agree(*gpu, *cpu),
                    "{transfer:?} {size} bin {bin}: GPU {gpu} dB, CPU {cpu} dB"
                );
            }
        }
    }
}
