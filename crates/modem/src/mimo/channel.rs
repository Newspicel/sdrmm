use num_complex::Complex;
use sdrmm_dsp::math::linalg::{CMat, Eigen, HermitianEigen, LinalgError};

use super::{MAX_DIM, Mat};

/// A channel taken apart into the independent paths it offers: how strong each is, the
/// transmit weights that excite it and the receive weights that pick it out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Svd {
    /// The gain of each path, strongest first.
    pub values: [f32; MAX_DIM],
    paths: usize,
    /// One column of receive weights for each path.
    pub left: Mat,
    /// One column of transmit weights for each path: the precoder.
    pub right: Mat,
}

impl Svd {
    #[must_use]
    pub fn values(&self) -> &[f32] {
        &self.values[..self.paths]
    }

    /// How many paths stand within `span_db` of the strongest.
    #[must_use]
    pub fn rank(&self, span_db: f32) -> usize {
        let floor = self.values[0] * 10f32.powf(-span_db / 20.0);
        self.values()
            .iter()
            .filter(|&&value| value > 0.0 && value >= floor)
            .count()
    }

    /// The strongest path over the weakest, in dB: 0 is a channel whose streams do not disturb
    /// each other, and it grows without bound as two of them become one.
    #[must_use]
    pub fn condition_db(&self) -> f32 {
        match self.values() {
            [] => f32::INFINITY,
            [first, .., last] if *last > 0.0 => 20.0 * (first / last).log10(),
            [only] if *only > 0.0 => 0.0,
            _ => f32::INFINITY,
        }
    }

    /// What the channel carries in bit/s/Hz at signal to noise `snr`, the power shared evenly
    /// over the streams.
    #[must_use]
    pub fn capacity(&self, snr: f32) -> f32 {
        let share = snr / self.paths.max(1) as f32;
        self.values()
            .iter()
            .map(|value| (1.0 + share * value * value).log2())
            .sum()
    }
}

/// Splits channels of one width into their paths.
pub struct SvdSolver {
    streams: usize,
    gram: CMat,
    eigen: HermitianEigen,
    found: Eigen,
}

impl SvdSolver {
    pub fn new(streams: usize) -> Result<Self, LinalgError> {
        if streams == 0 || streams > MAX_DIM {
            return Err(LinalgError::Order(streams));
        }
        Ok(Self {
            streams,
            gram: CMat::zeros(streams)?,
            eigen: HermitianEigen::new(streams)?,
            found: Eigen::new(),
        })
    }

    pub fn solve(&mut self, channel: &Mat) -> Result<Svd, LinalgError> {
        if channel.cols() != self.streams {
            return Err(LinalgError::Order(channel.cols()));
        }
        let n = self.streams;
        let gram = channel.gram();
        for row in 0..n {
            for col in 0..n {
                self.gram.set(row, col, gram[(row, col)]);
            }
        }
        self.eigen.solve(&self.gram, &mut self.found)?;
        let mut order = [0, 1, 2, 3];
        let powers = self.found.values();
        order[..n].sort_unstable_by(|&a, &b| powers[b].total_cmp(&powers[a]));
        let mut svd = Svd {
            values: [0.0; MAX_DIM],
            paths: n,
            left: Mat::zeros(channel.rows(), n),
            right: Mat::zeros(n, n),
        };
        for (path, &index) in order[..n].iter().enumerate() {
            let value = powers[index].max(0.0).sqrt();
            svd.values[path] = value;
            let weights = self.found.vector(index);
            for (stream, weight) in weights.iter().enumerate().take(n) {
                svd.right[(stream, path)] = *weight;
            }
            for antenna in 0..channel.rows() {
                let through: Complex<f32> = channel
                    .row(antenna)
                    .iter()
                    .zip(weights)
                    .map(|(a, b)| a * b)
                    .sum();
                svd.left[(antenna, path)] = if value > 0.0 {
                    through / value
                } else {
                    Complex::new(0.0, 0.0)
                };
            }
        }
        Ok(svd)
    }
}

/// Shares `power` over paths so the channel carries the most: `gains` is each path's signal
/// to noise at unit power, and a path too weak to be worth any gets none.
pub fn waterfill(gains: &[f32], power: f32, shares: &mut [f32]) {
    let n = gains.len().min(shares.len());
    shares.fill(0.0);
    let mut order = [0_usize; MAX_DIM];
    let n = n.min(MAX_DIM);
    for (slot, index) in order.iter_mut().zip(0..n) {
        *slot = index;
    }
    order[..n].sort_unstable_by(|&a, &b| gains[b].total_cmp(&gains[a]));
    for used in (1..=n).rev() {
        let paths = &order[..used];
        if gains[paths[used - 1]] <= 0.0 {
            continue;
        }
        let floor: f32 = paths.iter().map(|&path| 1.0 / gains[path]).sum();
        let level = (power + floor) / used as f32;
        if level > 1.0 / gains[paths[used - 1]] {
            for &path in paths {
                shares[path] = level - 1.0 / gains[path];
            }
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channel() -> Mat {
        Mat::from_rows([
            [Complex::new(0.9, 0.1), Complex::new(-0.3, 0.6)],
            [Complex::new(0.2, -0.7), Complex::new(0.8, 0.4)],
            [Complex::new(-0.5, 0.3), Complex::new(0.1, -0.9)],
        ])
    }

    #[test]
    fn precoding_and_combining_leave_only_the_paths() {
        let svd = SvdSolver::new(2).unwrap().solve(&channel()).unwrap();
        let through = svd.left.hermitian().mul(&channel()).mul(&svd.right);
        for row in 0..2 {
            for col in 0..2 {
                let want = if row == col { svd.values[row] } else { 0.0 };
                assert!((through[(row, col)] - want).norm() < 1e-4, "{row} {col}");
            }
        }
        assert!(svd.values[0] >= svd.values[1] && svd.values[1] > 0.0);
        assert_eq!(svd.values().len(), 2);
    }

    #[test]
    fn rank_condition_and_capacity_tell_a_good_channel_from_a_poor_one() {
        let mut solver = SvdSolver::new(2).unwrap();
        let one = Complex::new(1.0, 0.0);
        let clean = solver.solve(&Mat::identity(2)).unwrap();
        assert_eq!(clean.rank(20.0), 2);
        assert!(clean.condition_db().abs() < 1e-3);
        assert!((clean.capacity(2.0) - 2.0).abs() < 1e-4);
        let twin = Mat::from_rows([[one, one], [one, one]]).scaled(std::f32::consts::FRAC_1_SQRT_2);
        let twin = solver.solve(&twin).unwrap();
        assert_eq!(twin.rank(20.0), 1);
        assert!(twin.condition_db() > 60.0);
        assert!(twin.capacity(2.0) < clean.capacity(2.0));
        assert_eq!(solver.solve(&Mat::zeros(2, 2)).unwrap().rank(20.0), 0);
        assert!(solver.solve(&Mat::zeros(2, 3)).is_err());
        assert!(SvdSolver::new(0).is_err() && SvdSolver::new(5).is_err());
    }

    #[test]
    fn water_fills_the_strong_paths_first() {
        let mut shares = [0.0; 3];
        waterfill(&[10.0, 1.0, 0.01], 1.0, &mut shares);
        assert!((shares.iter().sum::<f32>() - 1.0).abs() < 1e-5);
        assert!(shares[0] > shares[1] && shares[1] > 0.0);
        assert_eq!(shares[2], 0.0);
        waterfill(&[4.0, 4.0], 2.0, &mut shares);
        assert!((shares[0] - 1.0).abs() < 1e-5 && (shares[1] - 1.0).abs() < 1e-5);
        waterfill(&[0.0, 0.0], 1.0, &mut shares);
        assert_eq!(shares, [0.0; 3]);
    }
}
