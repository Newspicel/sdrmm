use num_complex::Complex;

use super::Impairment;
use crate::ber::rng::Rng;

#[derive(Clone, Copy, Debug)]
pub enum MultipathProfile {
    TwoRay {
        delay_samples: usize,
        relative_db: f64,
        phase_rad: f64,
    },
    ExponentialPdp {
        rms_delay_spread_samples: f64,
        taps: usize,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct Multipath {
    profile: MultipathProfile,
}

impl Multipath {
    #[must_use]
    pub fn new(profile: MultipathProfile) -> Self {
        Self { profile }
    }

    #[must_use]
    pub fn taps(&self, rng: &mut Rng) -> Vec<Complex<f64>> {
        let mut h = match self.profile {
            MultipathProfile::TwoRay {
                delay_samples,
                relative_db,
                phase_rad,
            } => {
                let mut h = vec![Complex::new(0.0, 0.0); delay_samples + 1];
                h[0] = Complex::new(1.0, 0.0);
                let r = 10f64.powf(relative_db / 20.0);
                let (sin, cos) = phase_rad.sin_cos();
                h[delay_samples] = Complex::new(r * cos, r * sin);
                h
            }
            MultipathProfile::ExponentialPdp {
                rms_delay_spread_samples,
                taps,
            } => (0..taps)
                .map(|k| {
                    let mag = (-(k as f64) / (2.0 * rms_delay_spread_samples)).exp();
                    let phase = std::f64::consts::TAU * rng.uniform();
                    let (sin, cos) = phase.sin_cos();
                    Complex::new(mag * cos, mag * sin)
                })
                .collect(),
        };
        let power: f64 = h.iter().map(num_complex::Complex::norm_sqr).sum();
        let scale = 1.0 / power.sqrt();
        for tap in &mut h {
            *tap *= scale;
        }
        h
    }
}

impl Impairment for Multipath {
    fn apply(&self, x: &mut Vec<Complex<f32>>, rng: &mut Rng) {
        let h = self.taps(rng);
        let src = x.clone();
        for (n, s) in x.iter_mut().enumerate() {
            let mut acc = Complex::new(0.0f64, 0.0);
            for (k, tap) in h.iter().enumerate() {
                if let Some(v) = n.checked_sub(k).and_then(|i| src.get(i)) {
                    acc += tap * Complex::new(f64::from(v.re), f64::from(v.im));
                }
            }
            *s = Complex::new(acc.re as f32, acc.im as f32);
        }
    }
}

/// One copy of the signal: `delay_samples` late, scaled by `gain` and turning at its own
/// Doppler.
#[derive(Clone, Copy, Debug)]
pub struct Path {
    delay_samples: usize,
    gain: f64,
    doppler_cycles_per_sample: f64,
}

impl Path {
    #[must_use]
    pub fn new(delay_samples: usize, gain: f64, doppler_cycles_per_sample: f64) -> Self {
        Self {
            delay_samples,
            gain,
            doppler_cycles_per_sample,
        }
    }

    #[must_use]
    pub fn direct() -> Self {
        Self::new(0, 1.0, 0.0)
    }

    fn weight_at(&self, n: usize) -> Complex<f64> {
        let theta = std::f64::consts::TAU * (self.doppler_cycles_per_sample * n as f64).fract();
        Complex::from_polar(self.gain, theta)
    }
}

/// The signal heard over several paths at once, each with its own delay, gain and Doppler, summed
/// at unit total power so the impairment moves no level a later SNR is set against.
#[derive(Clone, Debug)]
pub struct DopplerPaths {
    paths: Vec<Path>,
    scale: f64,
}

impl DopplerPaths {
    /// # Panics
    /// When no path carries power, since such a channel delivers nothing to normalise.
    #[must_use]
    pub fn new(paths: impl IntoIterator<Item = Path>) -> Self {
        let paths: Vec<Path> = paths.into_iter().collect();
        let power: f64 = paths.iter().map(|path| path.gain * path.gain).sum();
        assert!(
            power.is_finite() && power > 0.0,
            "a channel needs a path that carries power"
        );
        Self {
            paths,
            scale: power.sqrt().recip(),
        }
    }

    /// The direct path and one echo `relative_db` below it, turning at its Doppler.
    #[must_use]
    pub fn echo(delay_samples: usize, relative_db: f64, doppler_cycles_per_sample: f64) -> Self {
        let gain = 10f64.powf(relative_db / 20.0);
        Self::new([
            Path::direct(),
            Path::new(delay_samples, gain, doppler_cycles_per_sample),
        ])
    }
}

impl Impairment for DopplerPaths {
    fn apply(&self, x: &mut Vec<Complex<f32>>, _rng: &mut Rng) {
        let src = x.clone();
        for (n, s) in x.iter_mut().enumerate() {
            let y: Complex<f64> = self
                .paths
                .iter()
                .filter_map(|path| {
                    let v = src[n.checked_sub(path.delay_samples)?];
                    Some(Complex::new(f64::from(v.re), f64::from(v.im)) * path.weight_at(n))
                })
                .sum::<Complex<f64>>()
                * self.scale;
            *s = Complex::new(y.re as f32, y.im as f32);
        }
    }
}

#[cfg(test)]
mod tests {
    use num_complex::Complex;

    use super::{DopplerPaths, Multipath, MultipathProfile, Path};
    use crate::ber::{
        impair::{Impairment, mean_power, testutil::white},
        rng::Rng,
    };

    fn measured_taps(channel: &Multipath, max_lag: usize, seed: u64) -> Vec<Complex<f64>> {
        let x = white(&mut Rng::new(seed), 200_000);
        let mut y = x.clone();
        channel.apply(&mut y, &mut Rng::new(seed ^ 1));
        (0..=max_lag)
            .map(|k| {
                let mut acc = Complex::new(0.0f64, 0.0);
                for n in max_lag..y.len() {
                    let a = Complex::new(f64::from(y[n].re), f64::from(y[n].im));
                    let b = Complex::new(f64::from(x[n - k].re), f64::from(x[n - k].im));
                    acc += a * b.conj();
                }
                acc / (y.len() - max_lag) as f64
            })
            .collect()
    }

    #[test]
    fn two_ray_impulse_response_reads_back() {
        let channel = Multipath::new(MultipathProfile::TwoRay {
            delay_samples: 7,
            relative_db: -6.0,
            phase_rad: 1.0,
        });
        let r = measured_taps(&channel, 12, 0x2a4a);
        let echo = r[7] / r[0];
        let level_db = 20.0 * echo.norm().log10();
        assert!((level_db + 6.0).abs() < 0.3, "echo level {level_db} dB");
        assert!((echo.arg() - 1.0).abs() < 0.05, "echo phase {}", echo.arg());
        for (k, tap) in r.iter().enumerate() {
            if k != 0 && k != 7 {
                assert!(tap.norm() < 0.02, "spurious tap at {k}: {}", tap.norm());
            }
        }
    }

    #[test]
    fn exponential_pdp_tap_powers_read_back() {
        let spread = 2.0;
        let taps = 6;
        let channel = Multipath::new(MultipathProfile::ExponentialPdp {
            rms_delay_spread_samples: spread,
            taps,
        });
        let r = measured_taps(&channel, taps - 1, 0xedf);
        let total: f64 = (0..taps).map(|k| (-(k as f64) / spread).exp()).sum();
        for (k, tap) in r.iter().enumerate() {
            let expected = ((-(k as f64) / spread).exp() / total).sqrt();
            assert!(
                (tap.norm() - expected).abs() < 0.01,
                "tap {k}: expected |h| {expected}, measured {}",
                tap.norm()
            );
        }
    }

    #[test]
    fn a_moving_echo_turns_at_its_doppler() {
        let mut impulse = vec![Complex::new(0.0f32, 0.0); 64];
        impulse[10] = Complex::new(1.0, 0.0);
        let mut y = impulse.clone();
        DopplerPaths::echo(5, 0.0, 0.01).apply(&mut y, &mut Rng::new(1));
        let echo = Complex::new(f64::from(y[15].re), f64::from(y[15].im))
            / Complex::new(f64::from(y[10].re), f64::from(y[10].im));
        assert!(
            (echo.norm() - 1.0).abs() < 1e-5,
            "echo level {}",
            echo.norm()
        );
        let want = std::f64::consts::TAU * 0.15;
        assert!(
            (echo.arg() - want).abs() < 1e-5,
            "echo phase {}",
            echo.arg()
        );
    }

    #[test]
    fn normalisation_preserves_mean_power() {
        for profile in [
            MultipathProfile::TwoRay {
                delay_samples: 3,
                relative_db: -3.0,
                phase_rad: 0.4,
            },
            MultipathProfile::ExponentialPdp {
                rms_delay_spread_samples: 3.0,
                taps: 10,
            },
        ] {
            let x = white(&mut Rng::new(0x9099), 200_000);
            let mut y = x.clone();
            Multipath::new(profile).apply(&mut y, &mut Rng::new(7));
            let ratio = mean_power(&y) / mean_power(&x);
            assert!((ratio - 1.0).abs() < 0.02, "power ratio {ratio}");
        }
    }

    #[test]
    fn every_path_turns_at_its_own_doppler_at_unit_power() {
        let mut impulse = vec![Complex::new(0.0f32, 0.0); 64];
        impulse[10] = Complex::new(1.0, 0.0);
        let mut y = impulse;
        let paths = [
            Path::direct(),
            Path::new(3, 0.5, 0.02),
            Path::new(7, 0.3, -0.02),
        ];
        DopplerPaths::new(paths).apply(&mut y, &mut Rng::new(1));
        let at = |n: usize| Complex::new(f64::from(y[n].re), f64::from(y[n].im));
        let scale = (1.0f64 + 0.25 + 0.09).sqrt().recip();
        assert!((at(10).norm() - scale).abs() < 1e-6, "direct {}", at(10));
        for (n, gain, doppler) in [(13, 0.5, 0.02), (17, 0.3, -0.02)] {
            let echo = at(n) / at(10);
            assert!((echo.norm() - gain).abs() < 1e-5, "echo at {n}: {echo}");
            let want = std::f64::consts::TAU * (doppler * n as f64);
            assert!(
                (echo.arg() - want).abs() < 1e-5,
                "echo at {n}: phase {}",
                echo.arg()
            );
        }
        let silent = (0..64).filter(|n| ![10, 13, 17].contains(n));
        assert!(silent.into_iter().all(|n| at(n).norm() < 1e-9));
    }

    #[test]
    #[should_panic(expected = "a channel needs a path that carries power")]
    fn a_channel_without_power_is_refused() {
        let _ = DopplerPaths::new([Path::new(2, 0.0, 0.1)]);
    }
}
