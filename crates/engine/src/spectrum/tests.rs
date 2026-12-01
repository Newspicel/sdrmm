use super::*;
use crate::runtime::spectrum_size;

const RATES: [f64; 7] = [
    48_000.0,
    2_400_000.0,
    10_000_000.0,
    20_000_000.0,
    61_440_000.0,
    122_880_000.0,
    245_760_000.0,
];

#[test]
fn without_a_viewer_transforms_never_overlap_nor_cost_more() {
    for rate in RATES {
        let size = spectrum_size(rate);
        let analyzer = SpectrumAnalyzer::Cpu(CpuSpectrum::new(size, CPU_BUDGET));
        let viewed = analyzer.cadence(rate, size, Watch::Viewer(SpectrumOverlap::Auto));
        let background = analyzer.cadence(rate, size, Watch::Background);
        assert!(background.hop >= size, "{rate}");
        assert!(background.hop >= viewed.hop, "{rate}");
    }
    let background = SpectrumAnalyzer::Cpu(CpuSpectrum::new(16_384, CPU_BUDGET));
    assert_eq!(
        background.cadence(10e6, 16_384, Watch::Background),
        Cadence {
            hop: 16_384,
            averages: 20
        }
    );
}

#[test]
fn each_frame_averages_what_fits_its_period_within_the_budget() {
    for rate in RATES {
        let size = spectrum_size(rate);
        let cadence = Cadence::new(rate, size, CPU_BUDGET);
        let transforms_per_second = rate / cadence.hop as f64;
        assert!(
            transforms_per_second * size as f64 <= CPU_BUDGET * 1.001,
            "{rate}: {transforms_per_second} transforms/s of {size}"
        );
        if cadence.averages > 1 {
            let period = (cadence.hop as f64 * f64::from(cadence.averages)) / rate;
            let slack = cadence.hop as f64 / rate / 2.0;
            assert!(
                (period - 1.0 / TARGET_FPS).abs() <= slack + 1e-9,
                "{rate}: {period} s"
            );
        }
    }
}

#[test]
fn the_cpu_overlaps_every_sample_below_the_widest_rates() {
    for rate in &RATES[..5] {
        let size = spectrum_size(*rate);
        let cadence = Cadence::new(*rate, size, CPU_BUDGET);
        assert!(cadence.hop <= size / 2, "{rate}: hop {}", cadence.hop);
    }
    let widest = Cadence::new(245_760_000.0, 262_144, CPU_BUDGET);
    assert_eq!(widest.averages, 16, "keeps what the CPU always afforded");
}

#[test]
fn a_budget_for_every_sample_overlaps_the_widest_rate() {
    let cadence = Cadence::new(245_760_000.0, 262_144, 600e6);
    assert!(cadence.hop <= 262_144 / 2, "hop {}", cadence.hop);
    assert_eq!(cadence.averages, MAX_AVERAGES);
}

#[test]
fn slow_rates_keep_the_frame_rate_with_a_quarter_window_hop() {
    assert_eq!(
        Cadence::new(48_000.0, 4_096, CPU_BUDGET),
        Cadence {
            hop: 1_024,
            averages: 2
        }
    );
    assert_eq!(Cadence::new(8_000.0, 4_096, CPU_BUDGET).averages, 1);
}

#[test]
fn gpu_selection_only_targets_expensive_workloads() {
    assert!(!should_use_gpu(4096, 1));
    assert!(should_use_gpu(GPU_MIN_FFT_SIZE, 1));
    assert!(should_use_gpu(262_144, 1));
    assert!(!should_use_gpu(4096, 4));
    assert!(!should_use_gpu(16_384, 4));
    assert!(!should_use_gpu(12_345, 4));
}

#[cfg(feature = "gpu-fft")]
fn dithered_tone(len: usize) -> Vec<Complex<f32>> {
    sdrmm_decoder_test_support::complex_noise(0x1234_5679, 0.01, len)
        .into_iter()
        .enumerate()
        .map(|(index, dither)| {
            let phase = std::f32::consts::TAU * 117.3 * index as f32 / 1_024.0;
            Complex::from_polar(0.75, phase) + dither
        })
        .collect()
}

#[cfg(feature = "gpu-fft")]
fn reference_frames(
    samples: &[Complex<f32>],
    size: usize,
    cadence: Cadence,
    origin: u64,
) -> Vec<(u64, Vec<f32>)> {
    let mut analyzer = sdrmm_dsp::SpectrumAnalyzer::with_window(display_window(size));
    let transforms = (samples.len() - size) / cadence.hop + 1;
    let starts: Vec<_> = (0..transforms).map(|j| j * cadence.hop).collect();
    starts
        .chunks(cadence.averages as usize)
        .map(|frame| {
            let mut average = sdrmm_dsp::PowerAverage::new(size);
            for &start in frame {
                analyzer.accumulate(&samples[start..start + size], &mut average);
            }
            let mut db = vec![0.0; size];
            average.take_db(&mut db);
            let last = frame[frame.len() - 1];
            (origin + (last + size) as u64, db)
        })
        .collect()
}

#[cfg(feature = "gpu-fft")]
#[test]
#[ignore = "CI runs this explicitly with a guaranteed headless adapter"]
fn gpu_matches_cpu_when_a_hardware_adapter_is_available() {
    let context = match gpu::Context::new_for_test().map(Arc::new) {
        Ok(context) => context,
        Err(error) if std::env::var_os("SDRMM_REQUIRE_GPU_FFT_TEST").is_some() => {
            panic!("required GPU FFT test adapter is unavailable: {error}")
        }
        Err(_) => return,
    };
    let stream = gpu::spectrum::Stream::with_batch(context, STREAMED, 3).expect("GPU stream");
    frames_as_the_reference_does(stream);
}

#[cfg(feature = "gpu-fft")]
const STREAMED: usize = 1_024;
#[cfg(feature = "gpu-fft")]
const TUNING: Tuning = Tuning {
    center_hz: 100e6,
    span_hz: 2_400_000.0,
};

#[cfg(feature = "gpu-fft")]
#[test]
fn a_stream_frames_its_samples_as_the_reference_does_with_no_adapter() {
    let stream = gpu::spectrum::Stream::on_cpu_for_tests(STREAMED, 3).expect("stream");
    frames_as_the_reference_does(stream);
}

#[cfg(feature = "gpu-fft")]
#[test]
fn a_gpu_spectrum_whose_worker_panics_hands_over_to_the_cpu() {
    let stream = gpu::spectrum::Stream::on_cpu_for_tests(STREAMED, 3).expect("stream");
    stream.thread().inject_panic();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while stream.thread().alive() {
        assert!(std::time::Instant::now() < deadline, "the worker lived on");
        std::thread::yield_now();
    }
    let mut analyzer = SpectrumAnalyzer::Gpu {
        stream: Some(Box::new(stream)),
        budget: CPU_BUDGET,
        fallback: CpuSpectrum::new(STREAMED, CPU_BUDGET),
    };
    let cadence = Cadence {
        hop: STREAMED / 2,
        averages: 2,
    };
    let mut frames = 0;
    let mut publish = |_: SpectrumFrame, _: &[f32]| frames += 1;
    let samples = dithered_tone(STREAMED * 4);
    analyzer.push(&samples, 0, TUNING, cadence, &mut publish);
    assert!(
        matches!(analyzer, SpectrumAnalyzer::Gpu { stream: None, .. }),
        "the dead stream is still asked"
    );
    assert!(frames > 0, "the samples that found it dead were lost");
}

#[cfg(feature = "gpu-fft")]
fn frames_as_the_reference_does(mut stream: gpu::spectrum::Stream) {
    let size = STREAMED;
    let tuning = TUNING;
    let cadence = Cadence {
        hop: 300,
        averages: 7,
    };
    let origin = 5_000;
    let samples = dithered_tone(300 * 7 * 4 + size + 500);
    let expected = reference_frames(&samples, size, cadence, origin);
    assert_eq!(expected.len(), 5, "four whole frames and a partial one");

    let actual = std::cell::RefCell::new(Vec::new());
    let mut publish = |frame: SpectrumFrame, db: &[f32]| {
        assert_eq!(frame.center_hz, tuning.center_hz);
        actual.borrow_mut().push((frame.timestamp, db.to_vec()));
    };
    for (block, chunk) in samples.chunks(777).enumerate() {
        let index = origin + (block * 777) as u64;
        stream
            .push(chunk, index, tuning, cadence, &mut publish)
            .expect("push");
    }
    stream.restart();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while actual.borrow().len() < expected.len() {
        assert!(std::time::Instant::now() < deadline, "frames missing");
        stream.idle(&mut publish).expect("GPU spectrum");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }

    let actual = actual.into_inner();
    assert_eq!(actual.len(), expected.len());
    for ((stamp, gpu), (want_stamp, cpu)) in actual.iter().zip(&expected) {
        assert_eq!(stamp, want_stamp);
        for (bin, (&cpu, &gpu)) in cpu.iter().zip(gpu).enumerate() {
            assert!(
                (cpu - gpu).abs() < 0.1,
                "frame {stamp} bin {bin}: CPU {cpu} dB, GPU {gpu} dB"
            );
        }
    }
}

#[test]
fn a_scan_gets_faster_frames_until_they_grow_too_large() {
    for rate in RATES {
        let size = spectrum_size(rate);
        let analyzer = SpectrumAnalyzer::Cpu(CpuSpectrum::new(size, CPU_BUDGET));
        let shown = analyzer.cadence(rate, size, Watch::Viewer(SpectrumOverlap::Auto));
        let scanned = analyzer.cadence(rate, size, Watch::Scan(SpectrumOverlap::Auto));
        let period = |c: Cadence| c.hop as f64 * f64::from(c.averages) / rate;
        assert!(period(scanned) <= period(shown), "{rate}");
    }
    let rtl = SpectrumAnalyzer::Cpu(CpuSpectrum::new(4_096, CPU_BUDGET));
    let paced = rtl.cadence(2.4e6, 4_096, Watch::Scan(SpectrumOverlap::Auto));
    let period = paced.hop as f64 * f64::from(paced.averages) / 2.4e6;
    assert!((0.008..=0.012).contains(&period), "{period} s a frame");
    assert_eq!(scan_fps(4_096), SCAN_FPS);
    assert!(scan_fps(262_144) < 2.0 * TARGET_FPS);
}

#[test]
fn a_viewer_picks_how_far_the_cpu_overlaps() {
    let rate = 2_400_000.0;
    let size = spectrum_size(rate);
    let slow = SpectrumAnalyzer::Cpu(CpuSpectrum::new(size, unlapped_budget(size)));
    let at = |overlap| slow.cadence(rate, size, Watch::Viewer(overlap));
    let off = at(SpectrumOverlap::Off);
    assert!(off.hop >= size, "hop {}", off.hop);
    assert_eq!(off.averages, UNLAPPED_AVERAGES);
    assert_eq!(at(SpectrumOverlap::Auto), off);
    let full = at(SpectrumOverlap::Full);
    assert!(full.hop <= size / 2, "hop {}", full.hop);
    assert_eq!(full.averages, MAX_AVERAGES);
}
