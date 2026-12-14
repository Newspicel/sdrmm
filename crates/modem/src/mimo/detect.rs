use num_complex::Complex;

use super::{MAX_DIM, Mat};

const ZERO: Complex<f32> = Complex::new(0.0, 0.0);

/// A linear receiver: weights that turn what the antennas hear back into the streams, and how
/// far each stream then stands over the noise.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Equalizer {
    weights: Mat,
    gain: [f32; MAX_DIM],
}

impl Equalizer {
    /// Cancels every other stream outright, whatever that costs in noise. Nothing when the
    /// channel cannot tell its streams apart.
    #[must_use]
    pub fn zero_forcing(channel: &Mat) -> Option<Self> {
        let inverse = channel.gram().inverse()?;
        let mut gain = [0.0; MAX_DIM];
        for (stream, gain) in gain.iter_mut().enumerate().take(channel.cols()) {
            *gain = 1.0 / inverse[(stream, stream)].re;
        }
        Some(Self {
            weights: inverse.mul(&channel.hermitian()),
            gain,
        })
    }

    /// Weighs leftover interference against noise of power `noise` on each antenna, and takes
    /// the bias out, so a stream comes back at its own scale.
    #[must_use]
    pub fn mmse(channel: &Mat, noise: f32) -> Option<Self> {
        if noise.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
            return Self::zero_forcing(channel);
        }
        let mut weights = channel
            .gram()
            .loaded(noise)
            .inverse()?
            .mul(&channel.hermitian());
        let through = weights.mul(channel);
        let mut gain = [0.0; MAX_DIM];
        for (stream, gain) in gain.iter_mut().enumerate().take(channel.cols()) {
            let kept = through[(stream, stream)].re;
            if kept <= 0.0 {
                return None;
            }
            for antenna in 0..weights.cols() {
                weights[(stream, antenna)] /= kept;
            }
            *gain = noise * kept / (1.0 - kept).max(f32::EPSILON);
        }
        Some(Self { weights, gain })
    }

    #[must_use]
    pub const fn streams(&self) -> usize {
        self.weights.rows()
    }

    /// The streams out of one sample from every antenna.
    pub fn separate(&self, received: &[Complex<f32>], out: &mut [Complex<f32>]) {
        self.weights.apply(received, out);
    }

    /// A stream's signal to noise after separation, for noise of unit power on each antenna.
    #[must_use]
    pub fn gain(&self, stream: usize) -> f32 {
        self.gain.get(stream).copied().unwrap_or(0.0)
    }
}

/// The likeliest symbol on every stream at once: each combination of `points` is tried against
/// what the antennas heard. Writes the index of each stream's point and returns the distance
/// left. The cost grows as the points to the power of the streams.
pub fn maximum_likelihood(
    channel: &Mat,
    received: &[Complex<f32>],
    points: &[Complex<f32>],
    picks: &mut [usize],
) -> f32 {
    let streams = channel.cols().min(picks.len());
    let mut best = f32::INFINITY;
    if points.is_empty() || streams == 0 {
        return best;
    }
    let mut trial = [0_usize; MAX_DIM];
    let mut sent = [ZERO; MAX_DIM];
    let mut heard = [ZERO; MAX_DIM];
    loop {
        for (sent, &pick) in sent.iter_mut().zip(&trial).take(streams) {
            *sent = points[pick];
        }
        channel.apply(&sent[..streams], &mut heard);
        let distance: f32 = heard
            .iter()
            .zip(received)
            .take(channel.rows())
            .map(|(a, b)| (a - b).norm_sqr())
            .sum();
        if distance < best {
            best = distance;
            picks[..streams].copy_from_slice(&trial[..streams]);
        }
        let Some(next) = (0..streams).find(|&stream| trial[stream] + 1 < points.len()) else {
            return best;
        };
        trial[next] += 1;
        trial[..next].fill(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const QPSK: [Complex<f32>; 4] = [
        Complex::new(0.707, 0.707),
        Complex::new(-0.707, 0.707),
        Complex::new(-0.707, -0.707),
        Complex::new(0.707, -0.707),
    ];

    fn channel() -> Mat {
        Mat::from_rows([
            [Complex::new(0.9, 0.1), Complex::new(-0.3, 0.6)],
            [Complex::new(0.2, -0.7), Complex::new(0.8, 0.4)],
            [Complex::new(-0.5, 0.3), Complex::new(0.1, -0.9)],
        ])
    }

    fn heard(sent: &[Complex<f32>; 2]) -> [Complex<f32>; 3] {
        let mut out = [ZERO; 3];
        channel().apply(sent, &mut out);
        out
    }

    #[test]
    fn zero_forcing_gives_each_stream_back_alone() {
        let equalizer = Equalizer::zero_forcing(&channel()).expect("full rank");
        let sent = [QPSK[0], QPSK[2]];
        let mut out = [ZERO; 2];
        equalizer.separate(&heard(&sent), &mut out);
        assert!((out[0] - sent[0]).norm() < 1e-5);
        assert!((out[1] - sent[1]).norm() < 1e-5);
        assert_eq!(equalizer.streams(), 2);
        for stream in 0..2 {
            let alone: f32 = (0..3)
                .map(|antenna| channel()[(antenna, stream)].norm_sqr())
                .sum();
            assert!(equalizer.gain(stream) > 0.0 && equalizer.gain(stream) <= alone);
        }
        assert_eq!(equalizer.gain(9), 0.0);
    }

    #[test]
    fn mmse_is_unbiased_and_never_worse_than_zero_forcing() {
        let noise = 0.1;
        let zf = Equalizer::zero_forcing(&channel()).expect("full rank");
        let mmse = Equalizer::mmse(&channel(), noise).expect("full rank");
        let mut out = [ZERO; 2];
        mmse.separate(&heard(&[QPSK[1], ZERO]), &mut out);
        assert!((out[0] - QPSK[1]).norm() < 1e-5, "{}", out[0]);
        for stream in 0..2 {
            assert!(mmse.gain(stream) >= zf.gain(stream));
        }
        assert_eq!(Equalizer::mmse(&channel(), 0.0), Some(zf));
    }

    #[test]
    fn streams_one_cannot_tell_apart_are_refused() {
        let twin = Mat::from_rows([[QPSK[0], QPSK[0]], [QPSK[1], QPSK[1]]]);
        assert_eq!(Equalizer::zero_forcing(&twin), None);
        assert!(Equalizer::mmse(&twin, 0.1).is_some());
    }

    #[test]
    fn maximum_likelihood_finds_what_was_sent_through_noise() {
        let mut received = heard(&[QPSK[3], QPSK[1]]);
        received[0] += Complex::new(0.2, -0.15);
        received[2] += Complex::new(-0.1, 0.2);
        let mut picks = [9; 2];
        let left = maximum_likelihood(&channel(), &received, &QPSK, &mut picks);
        assert_eq!(picks, [3, 1]);
        assert!(left < 0.2);
        assert_eq!(
            maximum_likelihood(&channel(), &received, &[], &mut picks),
            f32::INFINITY
        );
    }
}
