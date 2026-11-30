use num_complex::Complex;

/// A complex FIR fed one sample at a time, for loops that steer each next sample by the last
/// output, such as a carrier NCO. Block filtering belongs to `Decimator`, which runs SIMD
/// kernels. Taps are summed in order, so outputs repeat bit for bit across targets.
#[derive(Clone, Debug)]
pub struct SampleFir {
    taps: Vec<f32>,
    history: Vec<Complex<f32>>,
    head: usize,
}

impl SampleFir {
    #[must_use]
    pub fn new(taps: Vec<f32>) -> Self {
        assert!(!taps.is_empty(), "taps must not be empty");
        let length = taps.len();
        Self {
            taps,
            history: vec![Complex::new(0.0, 0.0); 2 * length],
            head: 0,
        }
    }

    pub fn reset(&mut self) {
        self.history.fill(Complex::new(0.0, 0.0));
        self.head = 0;
    }

    /// Takes one sample and returns the filtered output for it.
    pub fn push(&mut self, sample: Complex<f32>) -> Complex<f32> {
        self.shift(sample);
        self.output()
    }

    /// Takes one sample without computing an output, for a caller that keeps only some.
    pub fn shift(&mut self, sample: Complex<f32>) {
        let length = self.taps.len();
        self.head = if self.head == 0 {
            length - 1
        } else {
            self.head - 1
        };
        self.history[self.head] = sample;
        self.history[self.head + length] = sample;
    }

    /// The output for the samples taken so far.
    #[must_use]
    pub fn output(&self) -> Complex<f32> {
        self.history[self.head..self.head + self.taps.len()]
            .iter()
            .zip(&self.taps)
            .fold(Complex::new(0.0, 0.0), |sum, (value, &tap)| {
                sum + *value * tap
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TAPS: [f32; 4] = [0.5, -0.25, 2.0, 1.0];

    fn impulse(fir: &mut SampleFir, len: usize) -> Vec<Complex<f32>> {
        (0..len)
            .map(|index| fir.push(Complex::new(f32::from(u8::from(index == 0)), 0.0)))
            .collect()
    }

    #[test]
    fn the_impulse_response_is_the_taps() {
        let mut fir = SampleFir::new(TAPS.to_vec());
        let response: Vec<f32> = impulse(&mut fir, 6).iter().map(|value| value.re).collect();
        assert_eq!(response, [0.5, -0.25, 2.0, 1.0, 0.0, 0.0]);
    }

    #[test]
    fn shift_then_output_matches_push() {
        let input: Vec<Complex<f32>> = (0..9)
            .map(|index| Complex::new(index as f32, 1.0 - index as f32))
            .collect();
        let mut pushed = SampleFir::new(TAPS.to_vec());
        let mut shifted = SampleFir::new(TAPS.to_vec());
        for &sample in &input {
            shifted.shift(sample);
            assert_eq!(pushed.push(sample), shifted.output());
        }
    }

    #[test]
    fn reset_forgets_the_history() {
        let mut fir = SampleFir::new(TAPS.to_vec());
        impulse(&mut fir, 2);
        fir.reset();
        let response: Vec<f32> = impulse(&mut fir, 4).iter().map(|value| value.re).collect();
        assert_eq!(response, TAPS);
    }
}
