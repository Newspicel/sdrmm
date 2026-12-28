use std::{
    collections::BTreeMap,
    sync::{Mutex, PoisonError},
};

#[cfg(feature = "gpu-fft")]
use std::sync::Arc;

use num_complex::Complex;
use sdrmm_dsp::blackman_harris;
use sdrmm_wire::SpectrumOverlap;

use crate::runtime::Watch;

pub(crate) use cpu::CpuSpectrum;
use cpu::cpu_budget;

mod cpu;
mod history;
#[cfg(feature = "gpu-fft")]
mod offload;

#[cfg(any(feature = "gpu-fft", test))]
const GPU_MIN_FFT_SIZE: usize = 32_768;
const TARGET_FPS: f64 = 30.0;
/// Frames a second while a scan steps the radio: each window costs a frame or two, so their
/// period is time the scan cannot spend elsewhere.
const SCAN_FPS: f64 = 100.0;
/// Most bins a second the scan pace publishes, so a wide lane's large frames fall back toward
/// the display rate instead of flooding the publisher.
const SCAN_BINS_PER_SECOND: f64 = 8_388_608.0;
const MAX_AVERAGES: u32 = 64;
/// Averages a frame without overlap, the cadence from before transforms overlapped.
const UNLAPPED_AVERAGES: u32 = 16;
/// Fewest averages a frame a viewer gets when more would exceed the display's share of a core.
/// Statistics and scans keep [`UNLAPPED_AVERAGES`].
const LEAN_AVERAGES: u32 = 4;
/// Most transformed samples per second the DSP thread spends on the display, however fast the
/// core. At 245.76 MS/s this keeps the 16 averages a frame the CPU path always had.
const CPU_BUDGET: f64 = 128e6;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SpectrumFrame {
    pub(crate) timestamp: u64,
    pub(crate) center_hz: f64,
    pub(crate) span_hz: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Tuning {
    pub(crate) center_hz: f64,
    pub(crate) span_hz: f32,
}

impl Tuning {
    pub(crate) const fn frame(self, timestamp: u64) -> SpectrumFrame {
        SpectrumFrame {
            timestamp,
            center_hz: self.center_hz,
            span_hz: self.span_hz,
        }
    }
}

/// How far apart transforms start and how many of them average into one published frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Cadence {
    pub(crate) hop: usize,
    pub(crate) averages: u32,
}

impl Cadence {
    /// Overlaps transforms as far as `budget` transformed samples per second allow, never closer
    /// than a quarter window, and averages what fits one frame period.
    pub(crate) fn new(sample_rate: f64, size: usize, budget: f64) -> Self {
        Self::paced(sample_rate, size, budget, TARGET_FPS)
    }

    /// The same at `fps` frames a second.
    pub(crate) fn paced(sample_rate: f64, size: usize, budget: f64, fps: f64) -> Self {
        let per_frame = (sample_rate / fps).max(1.0);
        let affordable = sample_rate * size as f64 / budget.max(1.0);
        let hop = (per_frame / f64::from(MAX_AVERAGES))
            .max(affordable)
            .max((size / 4) as f64)
            .ceil()
            .max(1.0) as usize;
        let averages = (per_frame / hop as f64).round() as u32;
        Self {
            hop,
            averages: averages.clamp(1, MAX_AVERAGES),
        }
    }
}

impl Cadence {
    /// The same cadence without overlap: transforms side by side, or as far apart as the
    /// budget already put them, so statistics never cost more than the display.
    pub(crate) fn unlapped(self, sample_rate: f64, size: usize) -> Self {
        let per_frame = (sample_rate / TARGET_FPS).max(1.0);
        let hop = self.hop.max(size).max(1);
        let averages = (per_frame / hop as f64).round() as u32;
        Self {
            hop,
            averages: averages.clamp(1, MAX_AVERAGES),
        }
    }

    /// One transform a frame: the least that still shows something.
    pub(crate) fn single(self, sample_rate: f64, size: usize) -> Self {
        let per_frame = (sample_rate / TARGET_FPS).max(1.0) as usize;
        Self {
            hop: self.hop.max(size).max(per_frame),
            averages: 1,
        }
    }
}

/// What a backend may spend on transforms of each size, timed once for the life of the process.
type Timed<T> = Mutex<BTreeMap<usize, T>>;

fn timed<T: Copy>(known: &Timed<T>, size: usize, time: impl FnOnce() -> Option<T>) -> Option<T> {
    let mut known = known.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(value) = known.get(&size) {
        return Some(*value);
    }
    let value = time()?;
    known.insert(size, value);
    Some(value)
}

pub(crate) struct SpectrumPlan {
    size: usize,
    cpu_budget: f64,
    #[cfg(feature = "gpu-fft")]
    gpu: Option<(Arc<gpu::Context>, f64)>,
}

impl SpectrumPlan {
    pub(crate) fn new(size: usize, lanes: usize) -> Self {
        #[cfg(feature = "gpu-fft")]
        {
            let gpu = should_use_gpu(size, lanes)
                .then(|| gpu_context(size, lanes))
                .flatten();
            Self {
                size,
                cpu_budget: cpu_budget(size),
                gpu,
            }
        }

        #[cfg(not(feature = "gpu-fft"))]
        {
            let _ = lanes;
            Self {
                size,
                cpu_budget: cpu_budget(size),
            }
        }
    }

    pub(crate) const fn size(&self) -> usize {
        self.size
    }

    pub(crate) fn analyzer(&self) -> SpectrumAnalyzer {
        #[cfg(feature = "gpu-fft")]
        if let Some((context, budget)) = &self.gpu {
            return SpectrumAnalyzer::Gpu(offload::Offload::new(
                context.clone(),
                *budget,
                CpuSpectrum::new(self.size, self.cpu_budget),
            ));
        }

        SpectrumAnalyzer::Cpu(CpuSpectrum::new(self.size, self.cpu_budget))
    }
}

#[cfg(feature = "gpu-fft")]
static GPU_BUDGETS: Timed<Option<f64>> = Mutex::new(BTreeMap::new());

#[cfg(feature = "gpu-fft")]
fn gpu_context(size: usize, lanes: usize) -> Option<(Arc<gpu::Context>, f64)> {
    let context = gpu::context()
        .inspect_err(|error| tracing::warn!(%error, "GPU spectrum unavailable; using CPU"))
        .ok()?;
    let budget = timed(&GPU_BUDGETS, size, || {
        gpu::spectrum::budget(context.clone(), size)
            .inspect_err(|error| tracing::warn!(%error, "GPU spectrum timing failed; using CPU"))
            .ok()
    })
    .flatten()?;
    tracing::info!(
        adapter = context.adapter_name(),
        fft_size = size,
        lanes,
        "using GPU spectrum"
    );
    Some((context.clone(), budget))
}

pub(crate) enum SpectrumAnalyzer {
    Cpu(CpuSpectrum),
    #[cfg(feature = "gpu-fft")]
    Gpu(offload::Offload),
}

impl SpectrumAnalyzer {
    /// The cadence its viewers ask for; without a viewer the same, but never overlapped.
    pub(crate) fn cadence(&self, sample_rate: f64, size: usize, watch: Watch) -> Cadence {
        let steady = unlapped_budget(size);
        match watch {
            Watch::Viewer(overlap) => Cadence::new(sample_rate, size, self.budget(size, overlap)),
            Watch::Shared(overlap) => {
                Cadence::new(sample_rate, size, self.budget(size, overlap).max(steady))
            }
            Watch::Scan(overlap) => Cadence::paced(
                sample_rate,
                size,
                self.budget(size, overlap).max(steady),
                scan_fps(size),
            ),
            Watch::Nobody | Watch::Background => {
                let budget = self.budget(size, SpectrumOverlap::Auto).max(steady);
                Cadence::new(sample_rate, size, budget).unlapped(sample_rate, size)
            }
        }
    }

    /// Transformed samples per second the display may take at `overlap`.
    fn budget(&self, size: usize, overlap: SpectrumOverlap) -> f64 {
        let (auto, most) = match self {
            Self::Cpu(spectrum) => (spectrum.budget(), CPU_BUDGET),
            #[cfg(feature = "gpu-fft")]
            Self::Gpu(offload) => offload.budgets(),
        };
        match overlap {
            SpectrumOverlap::Off => unlapped_budget(size).min(auto),
            SpectrumOverlap::Auto => auto,
            SpectrumOverlap::Full => most.max(auto),
        }
    }

    /// Whether the calling thread pays for the transforms.
    pub(crate) const fn on_cpu(&self) -> bool {
        match self {
            Self::Cpu(_) => true,
            #[cfg(feature = "gpu-fft")]
            Self::Gpu(offload) => offload.on_cpu(),
        }
    }

    /// Learns whether someone watched the last `samples`, so a GPU is held only then.
    pub(crate) fn follow(
        &mut self,
        watched: bool,
        samples: usize,
        rate: f64,
        publish: &mut impl FnMut(SpectrumFrame, &[f32]),
    ) {
        match self {
            Self::Cpu(_) => {
                let _ = (watched, samples, rate, publish);
            }
            #[cfg(feature = "gpu-fft")]
            Self::Gpu(offload) => offload.follow(watched, samples, rate, publish),
        }
    }

    pub(crate) fn push(
        &mut self,
        samples: &[Complex<f32>],
        index: u64,
        tuning: Tuning,
        cadence: Cadence,
        publish: &mut impl FnMut(SpectrumFrame, &[f32]),
    ) {
        match self {
            Self::Cpu(spectrum) => spectrum.push(samples, index, tuning, cadence, publish),
            #[cfg(feature = "gpu-fft")]
            Self::Gpu(offload) => offload.push(samples, index, tuning, cadence, publish),
        }
    }

    pub(crate) fn restart(&mut self, publish: &mut impl FnMut(SpectrumFrame, &[f32])) {
        match self {
            Self::Cpu(spectrum) => spectrum.restart(publish),
            #[cfg(feature = "gpu-fft")]
            Self::Gpu(offload) => offload.restart(publish),
        }
    }

    pub(crate) fn idle(
        &mut self,
        cadence: Cadence,
        publish: &mut impl FnMut(SpectrumFrame, &[f32]),
    ) {
        match self {
            Self::Cpu(spectrum) => spectrum.idle(cadence, publish),
            #[cfg(feature = "gpu-fft")]
            Self::Gpu(offload) => offload.idle(cadence, publish),
        }
    }
}

fn scan_fps(size: usize) -> f64 {
    (SCAN_BINS_PER_SECOND / size.max(1) as f64).clamp(TARGET_FPS, SCAN_FPS)
}

/// Transformed samples per second that average [`UNLAPPED_AVERAGES`] a frame, side by side at
/// all but the slowest rates.
fn unlapped_budget(size: usize) -> f64 {
    TARGET_FPS * f64::from(UNLAPPED_AVERAGES) * size as f64
}

fn lean_budget(size: usize) -> f64 {
    TARGET_FPS * f64::from(LEAN_AVERAGES) * size as f64
}

pub(crate) fn display_window(size: usize) -> Vec<f32> {
    blackman_harris(size)
}

pub(crate) fn cpu_analyzer(size: usize) -> sdrmm_dsp::SpectrumAnalyzer {
    sdrmm_dsp::SpectrumAnalyzer::with_window(display_window(size))
}

#[cfg(any(feature = "gpu-fft", test))]
fn should_use_gpu(size: usize, _lanes: usize) -> bool {
    size.is_power_of_two() && size >= GPU_MIN_FFT_SIZE
}

#[cfg(feature = "gpu-fft")]
use crate::gpu;

#[cfg(test)]
mod tests;
