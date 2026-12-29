use std::{
    any::{Any, TypeId},
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex, PoisonError, Weak},
};

use num_complex::Complex;
use realfft::{ComplexToReal, FftError, RealFftPlanner, RealToComplex};
use rustfft::{Fft, FftDirection, FftNum, FftPlanner, num_traits::Zero};

#[derive(Clone)]
pub struct Transform<T: FftNum = f32> {
    plan: Arc<dyn Fft<T>>,
    scratch: Vec<Complex<T>>,
}

impl<T: FftNum> Transform<T> {
    #[must_use]
    pub fn forward(len: usize) -> Self {
        Self::planned(len, FftDirection::Forward)
    }

    #[must_use]
    pub fn inverse(len: usize) -> Self {
        Self::planned(len, FftDirection::Inverse)
    }

    fn planned(len: usize, direction: FftDirection) -> Self {
        let plan = shared_plan(len, direction);
        let scratch = vec![Complex::zero(); plan.get_inplace_scratch_len()];
        Self { plan, scratch }
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.plan.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.plan.len() == 0
    }

    pub fn process(&mut self, buf: &mut [Complex<T>]) {
        self.plan.process_with_scratch(buf, &mut self.scratch);
    }

    #[must_use]
    pub fn scratch_len(&self) -> usize {
        self.scratch.len()
    }

    pub fn process_with_scratch(&self, buf: &mut [Complex<T>], scratch: &mut [Complex<T>]) {
        self.plan.process_with_scratch(buf, scratch);
    }
}

/// A plan some transform may still hold.
trait Planned: Send + Sync {
    fn in_use(&self) -> bool;
    fn as_any(&self) -> &dyn Any;
}

impl<T: FftNum> Planned for Weak<dyn Fft<T>> {
    fn in_use(&self) -> bool {
        self.strong_count() > 0
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// A plan's sample type, its length and whether it runs forward.
type PlanKey = (TypeId, usize, bool);

/// Every plan in use. A plan is tables and nothing else, so all transforms of one length
/// and direction share one, and the last of them to go frees it.
static PLANS: LazyLock<Mutex<HashMap<PlanKey, Box<dyn Planned>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn shared_plan<T: FftNum>(len: usize, direction: FftDirection) -> Arc<dyn Fft<T>> {
    let key = (TypeId::of::<T>(), len, direction == FftDirection::Forward);
    let mut plans = PLANS.lock().unwrap_or_else(PoisonError::into_inner);
    let kept = plans
        .get(&key)
        .and_then(|plan| plan.as_any().downcast_ref::<Weak<dyn Fft<T>>>())
        .and_then(Weak::upgrade);
    if let Some(plan) = kept {
        return plan;
    }
    let plan = FftPlanner::new().plan_fft(len, direction);
    plans.retain(|_, plan| plan.in_use());
    plans.insert(key, Box::new(Arc::downgrade(&plan)));
    plan
}

/// A real forward and inverse FFT pair of one length, with its scratch.
pub struct RealTransform {
    len: usize,
    forward: Arc<dyn RealToComplex<f32>>,
    inverse: Arc<dyn ComplexToReal<f32>>,
    scratch: Vec<Complex<f32>>,
}

impl RealTransform {
    #[must_use]
    pub fn new(len: usize) -> Self {
        let mut planner = RealFftPlanner::<f32>::new();
        let forward = planner.plan_fft_forward(len);
        let inverse = planner.plan_fft_inverse(len);
        let scratch_len = forward.get_scratch_len().max(inverse.get_scratch_len());
        Self {
            len,
            forward,
            inverse,
            scratch: vec![Complex::zero(); scratch_len],
        }
    }

    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[must_use]
    pub const fn spectrum_len(&self) -> usize {
        self.len / 2 + 1
    }

    #[must_use]
    pub fn forward_scratch_len(&self) -> usize {
        self.forward.get_scratch_len()
    }

    pub fn forward_with_scratch(
        &self,
        input: &mut [f32],
        spectrum: &mut [Complex<f32>],
        scratch: &mut [Complex<f32>],
    ) -> Result<(), FftError> {
        self.forward.process_with_scratch(input, spectrum, scratch)
    }

    pub fn forward(
        &mut self,
        input: &mut [f32],
        spectrum: &mut [Complex<f32>],
    ) -> Result<(), FftError> {
        self.forward
            .process_with_scratch(input, spectrum, &mut self.scratch)
    }

    pub fn inverse(
        &mut self,
        spectrum: &mut [Complex<f32>],
        output: &mut [f32],
    ) -> Result<(), FftError> {
        self.inverse
            .process_with_scratch(spectrum, output, &mut self.scratch)
    }
}

impl Transform<f32> {
    pub fn process_unitary(&mut self, buf: &mut [Complex<f32>]) {
        self.process(buf);
        scale(buf, (self.len() as f32).sqrt().recip());
    }
}

/// A planned transform and its inverse, with the scratch both need already sized.
///
/// Planning is the expensive part and reuse is the whole point: a processor builds one of these
/// when its size is settled and transforms in place from then on without touching the allocator.
#[derive(Clone)]
pub struct FftPair<T: FftNum = f32> {
    forward: Transform<T>,
    inverse: Transform<T>,
}

impl<T: FftNum> FftPair<T> {
    #[must_use]
    pub fn new(len: usize) -> Self {
        Self {
            forward: Transform::forward(len),
            inverse: Transform::inverse(len),
        }
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.forward.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.forward.is_empty()
    }

    pub fn forward(&mut self, buf: &mut [Complex<T>]) {
        self.forward.process(buf);
    }

    pub fn inverse(&mut self, buf: &mut [Complex<T>]) {
        self.inverse.process(buf);
    }
}

impl FftPair<f32> {
    pub fn inverse_scaled(&mut self, buf: &mut [Complex<f32>]) {
        self.inverse(buf);
        scale(buf, 1.0 / self.len() as f32);
    }

    pub fn forward_unitary(&mut self, buf: &mut [Complex<f32>]) {
        self.forward.process_unitary(buf);
    }

    pub fn inverse_unitary(&mut self, buf: &mut [Complex<f32>]) {
        self.inverse.process_unitary(buf);
    }
}

fn scale(buf: &mut [Complex<f32>], factor: f32) {
    #[cfg(target_arch = "aarch64")]
    {
        use std::arch::aarch64::{vld1q_f32, vmulq_n_f32, vst1q_f32};
        let (chunks, tail) = buf.as_chunks_mut::<4>();
        unsafe {
            for chunk in chunks {
                let p = chunk.as_mut_ptr().cast::<f32>();
                vst1q_f32(p, vmulq_n_f32(vld1q_f32(p), factor));
                vst1q_f32(p.add(4), vmulq_n_f32(vld1q_f32(p.add(4)), factor));
            }
        }
        for value in tail {
            *value *= factor;
        }
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        for value in buf.iter_mut() {
            *value *= factor;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::f32::consts::TAU;

    use super::*;

    fn tables<T: FftNum>(transform: &Transform<T>) -> *const () {
        Arc::as_ptr(&transform.plan).cast()
    }

    #[test]
    fn transforms_of_one_length_and_direction_share_a_plan() {
        let first = Transform::<f32>::forward(1_536);
        let second = Transform::<f32>::forward(1_536);
        assert_eq!(tables(&first), tables(&second));
        assert_ne!(tables(&first), tables(&Transform::<f32>::inverse(1_536)));
        assert_ne!(tables(&first), tables(&Transform::<f32>::forward(1_538)));
        assert_ne!(tables(&first), tables(&Transform::<f64>::forward(1_536)));
    }

    #[test]
    fn the_last_transform_to_go_frees_its_plan() {
        let transform = Transform::<f32>::forward(1_792);
        let plan = Arc::downgrade(&transform.plan);
        let shared = transform.clone();
        drop(transform);
        assert_eq!(plan.strong_count(), 1);
        drop(shared);
        assert_eq!(plan.strong_count(), 0);
    }

    #[test]
    fn a_round_trip_returns_the_input() {
        let mut fft = FftPair::new(64);
        let original: Vec<Complex<f32>> = (0..64)
            .map(|k| Complex::from_polar(1.0, TAU * 3.0 * k as f32 / 64.0))
            .collect();
        let mut buf = original.clone();
        fft.forward(&mut buf);
        fft.inverse_scaled(&mut buf);
        for (index, (a, b)) in original.iter().zip(&buf).enumerate() {
            assert!((a - b).norm() < 1e-4, "sample {index}: {a} vs {b}");
        }
    }

    #[test]
    fn the_unitary_pair_keeps_energy_at_any_size() {
        for n in [8usize, 48, 80, 100] {
            let mut fft = FftPair::new(n);
            let original: Vec<Complex<f32>> = (0..n)
                .map(|k| Complex::new((k as f32).sin(), (0.7 * k as f32).cos()))
                .collect();
            let energy =
                |x: &[Complex<f32>]| x.iter().map(|v| f64::from(v.norm_sqr())).sum::<f64>();
            let mut buf = original.clone();
            fft.forward_unitary(&mut buf);
            assert!(
                (energy(&buf) / energy(&original) - 1.0).abs() < 1e-4,
                "n = {n}: energy moved"
            );
            fft.inverse_unitary(&mut buf);
            for (k, (a, b)) in buf.iter().zip(&original).enumerate() {
                assert!((a - b).norm() < 1e-4, "n = {n}, sample {k}");
            }
        }
    }

    #[test]
    fn a_tone_lands_in_its_own_bin() {
        let mut fft = FftPair::new(128);
        let mut buf: Vec<Complex<f32>> = (0..128)
            .map(|k| Complex::from_polar(1.0, TAU * 9.0 * k as f32 / 128.0))
            .collect();
        fft.forward(&mut buf);
        let peak = buf
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.norm().total_cmp(&b.1.norm()))
            .map(|(bin, _)| bin);
        assert_eq!(peak, Some(9));
        assert!((buf[9].norm() - 128.0).abs() < 1e-2);
    }

    #[test]
    fn real_transform_round_trips_accurately() {
        let n = 256;
        let mut rfft = RealTransform::new(n);
        let original: Vec<f32> = (0..n)
            .map(|k| {
                (TAU * 5.0 * k as f32 / n as f32).sin()
                    + 0.3 * (TAU * 17.0 * k as f32 / n as f32).cos()
            })
            .collect();
        let mut input = original.clone();
        let mut spectrum = vec![Complex::default(); rfft.spectrum_len()];
        let mut recovered = vec![0.0f32; n];
        rfft.forward(&mut input, &mut spectrum).unwrap();
        rfft.inverse(&mut spectrum, &mut recovered).unwrap();
        for (k, (a, b)) in original.iter().zip(&recovered).enumerate() {
            assert!((a - b / n as f32).abs() < 1e-4, "sample {k}: {a} vs {b}");
        }
    }
}
