use num_complex::Complex;

/// The lowest SNR a BPSK payload is read at: -15 dB.
const FAINTEST: f32 = 0.03;
/// The lowest SNR fourth moments are trusted to tell signal from noise at: -6 dB.
const FAINTEST_MOMENTS: f32 = 0.25;
/// The highest SNR any payload is read at: 30 dB.
const CLEANEST: f32 = 1_000.0;
/// The noise power under which decisions measure it better than fourth moments do.
const DECIDED_BELOW: f32 = 0.1;

/// What a payload's symbols say of its channel: the gain that puts them on a unit-energy
/// constellation and the noise power left then, the inverse of the SNR. Soft bits scaled by
/// it are true log-likelihood ratios, which the LDPC decoder's check update needs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Level {
    pub gain: f32,
    pub noise: f32,
}

impl Level {
    const UNKNOWN: Self = Self {
        gain: 1.0,
        noise: 1.0,
    };

    fn bounded(power: f32, signal: f32, faintest: f32) -> Self {
        if !power.is_normal() || power < 0.0 {
            return Self::UNKNOWN;
        }
        let signal = signal.clamp(
            power * faintest / (1.0 + faintest),
            power * CLEANEST / (1.0 + CLEANEST),
        );
        Self {
            gain: signal.sqrt().recip(),
            noise: (power - signal) / signal,
        }
    }

    /// Measured off the second and fourth moments of `symbols`, whose constellation has
    /// `kurtosis`: needs no phase and no decisions, so it holds below 0 dB.
    #[must_use]
    pub fn of_moments(symbols: &[Complex<f32>], kurtosis: f32) -> Self {
        let (mut second, mut fourth) = (0.0f64, 0.0f64);
        for symbol in symbols {
            let power = f64::from(symbol.norm_sqr());
            second += power;
            fourth += power * power;
        }
        let count = symbols.len().max(1) as f64;
        let (second, fourth) = (second / count, fourth / count);
        let spread = (2.0 - f64::from(kurtosis)).max(0.1);
        let signal = ((2.0 * second * second - fourth) / spread).max(0.0).sqrt();
        Self::bounded(second as f32, signal as f32, FAINTEST_MOMENTS)
    }

    /// The same level with its noise read off `error`, the mean squared distance of the
    /// scaled symbols to their nearest points, once the SNR is high enough to trust those.
    #[must_use]
    pub fn decided(self, error: f32) -> Self {
        if self.noise < DECIDED_BELOW && error.is_finite() {
            Self {
                noise: error.clamp(CLEANEST.recip(), DECIDED_BELOW),
                ..self
            }
        } else {
            self
        }
    }

    #[cfg(test)]
    #[must_use]
    pub fn snr_db(self) -> f32 {
        -10.0 * self.noise.log10()
    }
}

/// The power of a BPSK payload along the axis its symbols sit on and across it. Only noise
/// lies across, which measures a carrier far too faint for [`Level::of_moments`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Axes {
    along: f64,
    across: f64,
    count: usize,
}

impl Axes {
    /// Books a symbol turned onto the real axis and returns its soft value.
    pub fn take(&mut self, symbol: Complex<f32>) -> f32 {
        self.along += f64::from(symbol.re * symbol.re);
        self.across += f64::from(symbol.im * symbol.im);
        self.count += 1;
        symbol.re
    }

    #[must_use]
    pub fn level(&self) -> Level {
        let count = self.count.max(1) as f64;
        let (along, across) = (self.along / count, self.across / count);
        Level::bounded((along + across) as f32, (along - across) as f32, FAINTEST)
    }
}

#[cfg(test)]
mod tests {
    use sdrmm_modem_test_support::ber::{
        impair::{Awgn, Impairment},
        rng::Rng,
    };

    use super::super::frame::{Constellation, Modulation, modulate};
    use super::super::ldpc::Rate;
    use super::*;

    fn noisy(
        modulation: Modulation,
        symbols: usize,
        es_n0_db: f64,
        amplitude: f32,
    ) -> Vec<Complex<f32>> {
        let table = Constellation::new(modulation, Rate::R3_4);
        let mut rng = Rng::new(31);
        let bits: Vec<bool> = (0..symbols * table.bits())
            .map(|_| rng.next_u64() & 1 == 1)
            .collect();
        let mut out = Vec::new();
        modulate(&bits, &table, &mut out);
        let sigma = (10f64.powf(-es_n0_db / 10.0) / 2.0).sqrt();
        Awgn::with_sigma(sigma).apply(&mut out, &mut rng);
        for symbol in &mut out {
            *symbol *= amplitude;
        }
        out
    }

    #[test]
    fn moments_measure_gain_and_snr_within_a_decibel() {
        for (modulation, es_n0_db) in [
            (Modulation::Qpsk, -3.0),
            (Modulation::Qpsk, 1.0),
            (Modulation::Psk8, 6.0),
            (Modulation::Apsk16, 9.0),
        ] {
            let table = Constellation::new(modulation, Rate::R3_4);
            let level =
                Level::of_moments(&noisy(modulation, 16_200, es_n0_db, 0.4), table.kurtosis());
            assert!(
                (f64::from(level.snr_db()) - es_n0_db).abs() < 1.0,
                "{modulation:?} at {es_n0_db} dB read {}",
                level.snr_db()
            );
            assert!(
                (level.gain * 0.4 - 1.0).abs() < 0.1,
                "{modulation:?}: {}",
                level.gain
            );
        }
    }

    #[test]
    fn a_clean_or_empty_payload_stays_within_bounds() {
        let clean = Level::of_moments(&noisy(Modulation::Qpsk, 1_000, 80.0, 2.0), 1.0);
        assert!((clean.snr_db() - 30.0).abs() < 0.1, "{}", clean.snr_db());
        assert!((clean.gain - 0.5).abs() < 0.01);
        assert_eq!(Level::of_moments(&[], 1.0), Level::UNKNOWN);
        let noise = Level::of_moments(&noisy(Modulation::Qpsk, 8_000, -40.0, 1.0), 1.0);
        assert!((noise.snr_db() + 6.0).abs() < 0.3, "{}", noise.snr_db());
    }

    #[test]
    fn decisions_take_over_only_at_a_high_snr() {
        let faint = Level {
            gain: 1.0,
            noise: 0.5,
        };
        assert_eq!(faint.decided(0.01), faint);
        let clear = Level {
            gain: 2.0,
            noise: 0.05,
        };
        assert_eq!(clear.decided(0.02).noise, 0.02);
        assert_eq!(clear.decided(0.02).gain, 2.0);
        assert_eq!(clear.decided(0.0).noise, CLEANEST.recip());
    }

    #[test]
    fn the_axes_of_a_bpsk_payload_measure_it_ten_decibels_under_the_noise() {
        let mut rng = Rng::new(7);
        let mut symbols: Vec<Complex<f32>> = (0..30_780)
            .map(|_| Complex::new(if rng.next_u64() & 1 == 1 { 0.3 } else { -0.3 }, 0.0))
            .collect();
        let sigma = 0.3 * (10f64.powf(10.0 / 10.0) / 2.0).sqrt();
        Awgn::with_sigma(sigma).apply(&mut symbols, &mut rng);
        let mut axes = Axes::default();
        for &symbol in &symbols {
            axes.take(symbol);
        }
        let level = axes.level();
        assert!((level.snr_db() + 10.0).abs() < 1.0, "{}", level.snr_db());
        assert!((level.gain * 0.3 - 1.0).abs() < 0.12, "{}", level.gain);
    }
}
