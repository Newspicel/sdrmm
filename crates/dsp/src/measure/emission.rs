use num_complex::Complex;

use crate::{math::fft::Transform, math::window::hann};

const BINS: usize = 1_024;
const OCCUPIED_SHARE: f64 = 0.99;

/// The worst an averaged spectrum came to its mask: how far below the limit it stayed, negative
/// once it is over, and where, as an offset from the carrier.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MaskMargin {
    pub margin_db: f64,
    pub offset_hz: f64,
}

/// A mask laid over the meter's bins: the limit at each bin in ascending order, below 0 dB only
/// outside the necessary band, and how many bins one reference bandwidth spans.
struct BinLimits {
    limits: Vec<f64>,
    reference_bins: usize,
}

/// Measures how wide a signal is on the air: the band that holds 99 % of its power, averaged
/// over every block it is shown, and how far it stays inside an emission mask.
pub struct EmissionMeter {
    rate: f64,
    fft: Transform,
    window: Vec<f32>,
    block: Vec<Complex<f32>>,
    filled: usize,
    power: Vec<f64>,
    blocks: usize,
    mask: Option<BinLimits>,
}

impl EmissionMeter {
    #[must_use]
    pub fn new(rate: f64) -> Self {
        Self {
            rate,
            fft: Transform::forward(BINS),
            window: hann(BINS),
            block: vec![Complex::new(0.0, 0.0); BINS],
            filled: 0,
            power: vec![0.0; BINS],
            blocks: 0,
            mask: None,
        }
    }

    /// Lays a mask over the meter. `corners` are `(offset_hz, limit_db)` from `center_hz`,
    /// either side of it: the limit runs straight in dB between corners, holds the nearest one
    /// past either end, and steps where two share an offset. Levels are the power in
    /// `reference_hz` around a bin against the strongest such stretch, as dBsd in ITU-R SM.1541.
    /// A mask with no corners is no mask.
    #[must_use]
    pub fn with_mask(
        mut self,
        center_hz: f64,
        reference_hz: f64,
        corners: impl IntoIterator<Item = (f64, f64)>,
    ) -> Self {
        let mut corners: Vec<(f64, f64)> = corners
            .into_iter()
            .filter(|(offset, limit)| offset.is_finite() && limit.is_finite())
            .map(|(offset, limit)| (offset.abs(), limit))
            .collect();
        corners.sort_by(|a, b| a.0.total_cmp(&b.0));
        if corners.is_empty() || !center_hz.is_finite() {
            self.mask = None;
            return self;
        }
        let limits = (0..BINS)
            .map(|index| limit_at(&corners, (self.bin_hz(index) - center_hz).abs()))
            .collect();
        let bins = (reference_hz / (self.rate / BINS as f64)).round();
        let reference_bins = if bins.is_finite() {
            (bins as usize).clamp(1, BINS)
        } else {
            1
        };
        self.mask = Some(BinLimits {
            limits,
            reference_bins,
        });
        self
    }

    /// The offset from the carrier of the bin at `index`, counted up from the lowest.
    fn bin_hz(&self, index: usize) -> f64 {
        (index as f64 - (BINS / 2) as f64) * self.rate / BINS as f64
    }

    pub fn reset(&mut self) {
        self.filled = 0;
        self.blocks = 0;
        self.power.fill(0.0);
    }

    /// Whole blocks measured since the last reset.
    #[must_use]
    pub const fn blocks(&self) -> usize {
        self.blocks
    }

    pub fn push(&mut self, samples: &[Complex<f32>]) {
        for sample in samples {
            self.block[self.filled] = sample * self.window[self.filled];
            self.filled += 1;
            if self.filled == BINS {
                self.transform();
            }
        }
    }

    fn transform(&mut self) {
        self.fft.process(&mut self.block);
        for (sum, bin) in self.power.iter_mut().zip(&self.block) {
            *sum += f64::from(bin.norm_sqr());
        }
        self.filled = 0;
        self.blocks += 1;
    }

    /// The width in hertz that holds 99 % of the power, the rest split evenly below and above.
    /// `None` until a block of signal has been measured.
    #[must_use]
    pub fn occupied_hz(&self) -> Option<f64> {
        let total: f64 = self.power.iter().sum();
        if self.blocks == 0 || total <= 0.0 {
            return None;
        }
        let spare = total * (1.0 - OCCUPIED_SHARE) / 2.0;
        let ascending = |index: usize| self.power[(index + BINS / 2) % BINS];
        let edge = |bins: &mut dyn Iterator<Item = usize>| {
            let mut outside = 0.0;
            bins.take_while(|&index| {
                outside += ascending(index);
                outside <= spare
            })
            .count()
        };
        let below = edge(&mut (0..BINS));
        let above = edge(&mut (0..BINS).rev());
        let held = BINS.saturating_sub(below + above).max(1);
        Some(held as f64 * self.rate / BINS as f64)
    }

    /// The worst margin to the mask outside the necessary band, where its limit is below 0 dB.
    /// `None` without a mask, a mask that limits nothing, or a block of signal.
    #[must_use]
    pub fn mask_margin(&self) -> Option<MaskMargin> {
        let mask = self.mask.as_ref()?;
        if self.blocks == 0 {
            return None;
        }
        let reference = (0..BINS)
            .map(|index| self.reference_power(index, mask.reference_bins))
            .fold(0.0, f64::max);
        if reference <= 0.0 {
            return None;
        }
        let mut worst: Option<MaskMargin> = None;
        for (index, &limit) in mask.limits.iter().enumerate() {
            if limit >= 0.0 {
                continue;
            }
            let power = self.reference_power(index, mask.reference_bins);
            let margin_db = if power > 0.0 {
                limit - 10.0 * (power / reference).log10()
            } else {
                f64::INFINITY
            };
            if worst.is_none_or(|held| margin_db < held.margin_db) {
                worst = Some(MaskMargin {
                    margin_db,
                    offset_hz: self.bin_hz(index),
                });
            }
        }
        worst.filter(|held| held.margin_db.is_finite())
    }

    /// The power in `span` bins centred on the bin at ascending `index`, clipped at the edges.
    fn reference_power(&self, index: usize, span: usize) -> f64 {
        let first = index.saturating_sub(span / 2);
        let last = (first + span).min(BINS);
        (first..last)
            .map(|ascending| self.power[(ascending + BINS / 2) % BINS])
            .sum()
    }
}

/// The limit `corners` set `distance_hz` from the mask's centre.
fn limit_at(corners: &[(f64, f64)], distance_hz: f64) -> f64 {
    let Some(next) = corners
        .iter()
        .position(|&(offset, _)| offset >= distance_hz)
    else {
        return corners.last().map_or(0.0, |&(_, limit)| limit);
    };
    let (to_offset, to_limit) = corners[next];
    let Some(&(from_offset, from_limit)) = next.checked_sub(1).and_then(|at| corners.get(at))
    else {
        return to_limit;
    };
    let span = to_offset - from_offset;
    if span <= 0.0 {
        return to_limit;
    }
    from_limit + (to_limit - from_limit) * (distance_hz - from_offset) / span
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 48_000.0;

    fn carrier(offset_hz: f64, deviation_hz: f64, tone_hz: f64, len: usize) -> Vec<Complex<f32>> {
        let mut phase = 0.0f64;
        (0..len)
            .map(|n| {
                let audio = (std::f64::consts::TAU * tone_hz * n as f64 / RATE).sin();
                phase += std::f64::consts::TAU * (offset_hz + deviation_hz * audio) / RATE;
                Complex::new(phase.cos() as f32, phase.sin() as f32)
            })
            .collect()
    }

    fn measured(samples: &[Complex<f32>]) -> f64 {
        let mut meter = EmissionMeter::new(RATE);
        meter.push(samples);
        meter.occupied_hz().expect("a measurement")
    }

    #[test]
    fn nothing_is_reported_before_a_block_of_signal() {
        let mut meter = EmissionMeter::new(RATE);
        assert_eq!(meter.occupied_hz(), None);
        meter.push(&carrier(0.0, 0.0, 0.0, 500));
        assert_eq!(meter.occupied_hz(), None);
        let mut silent = EmissionMeter::new(RATE);
        silent.push(&vec![Complex::new(0.0, 0.0); 4_096]);
        assert_eq!(silent.blocks(), 4);
        assert_eq!(silent.occupied_hz(), None, "silence has no width");
    }

    #[test]
    fn a_bare_carrier_is_a_few_bins_wide_wherever_it_sits() {
        for offset in [0.0, 7_000.0, -11_000.0] {
            let width = measured(&carrier(offset, 0.0, 0.0, 48_000));
            assert!(width < 300.0, "carrier at {offset} Hz measured {width} Hz");
        }
    }

    #[test]
    fn frequency_modulation_widens_by_about_carsons_rule() {
        let narrow = measured(&carrier(0.0, 2_500.0, 1_000.0, 96_000));
        assert!(
            (5_000.0..9_000.0).contains(&narrow),
            "2.5 kHz deviation measured {narrow} Hz"
        );
        let wide = measured(&carrier(0.0, 5_000.0, 3_000.0, 96_000));
        assert!(
            (12_000.0..20_000.0).contains(&wide),
            "5 kHz deviation measured {wide} Hz"
        );
    }

    #[test]
    fn ragged_blocks_measure_the_same_and_reset_starts_over() {
        let signal = carrier(1_000.0, 2_500.0, 700.0, 20_480);
        let whole = measured(&signal);
        let mut ragged = EmissionMeter::new(RATE);
        for chunk in signal.chunks(333) {
            ragged.push(chunk);
        }
        assert_eq!(ragged.blocks(), 20);
        assert_eq!(ragged.occupied_hz(), Some(whole));
        ragged.reset();
        assert_eq!(ragged.occupied_hz(), None);
    }

    /// SM.1541's 12.5 kHz land mobile mask, Table 33, in a 125 Hz reference bandwidth.
    fn land_mobile(meter: EmissionMeter) -> EmissionMeter {
        meter.with_mask(
            0.0,
            125.0,
            [
                (0.0, 0.0),
                (6_250.0, 0.0),
                (6_250.0, -3.5),
                (9_750.0, -29.0),
                (31_250.0, -29.0),
            ],
        )
    }

    fn spur(signal: &mut [Complex<f32>], offset_hz: f64, amplitude: f32) {
        for (n, sample) in signal.iter_mut().enumerate() {
            let phase = std::f64::consts::TAU * offset_hz * n as f64 / RATE;
            *sample += Complex::from_polar(amplitude, phase as f32);
        }
    }

    fn margin(samples: &[Complex<f32>]) -> MaskMargin {
        let mut meter = land_mobile(EmissionMeter::new(RATE));
        meter.push(samples);
        meter.mask_margin().expect("a margin")
    }

    #[test]
    fn a_clean_fm_carrier_stays_inside_its_mask() {
        let clean = margin(&carrier(0.0, 2_500.0, 1_000.0, 48_000));
        assert!(clean.margin_db > 20.0, "clean margin {clean:?}");
        assert!(clean.offset_hz.abs() > 6_250.0, "judged in band: {clean:?}");
    }

    #[test]
    fn a_spur_breaks_the_mask_where_it_sits() {
        let mut signal = carrier(0.0, 2_500.0, 1_000.0, 48_000);
        spur(&mut signal, 15_000.0, 0.03);
        let spurred = margin(&signal);
        assert!(
            (-8.0..-2.0).contains(&spurred.margin_db),
            "spur at -24.5 dBsd against -29: {spurred:?}"
        );
        assert!(
            (spurred.offset_hz - 15_000.0).abs() < 100.0,
            "worst at {} Hz",
            spurred.offset_hz
        );
    }

    #[test]
    fn the_mask_sits_on_its_centre_not_the_carrier() {
        let tone = carrier(5_000.0, 0.0, 0.0, 48_000);
        let corners = [(0.0, 0.0), (500.0, 0.0), (500.0, -40.0)];
        let judged = |center_hz: f64| {
            let mut meter = EmissionMeter::new(RATE).with_mask(center_hz, 50.0, corners);
            meter.push(&tone);
            meter.mask_margin().expect("a margin")
        };
        let centred = judged(5_000.0);
        assert!(centred.margin_db > 0.0, "{centred:?}");
        let off = judged(0.0);
        assert!(off.margin_db < -30.0, "{off:?}");
        assert!((off.offset_hz - 5_000.0).abs() < 100.0, "{off:?}");
    }

    #[test]
    fn no_mask_or_no_signal_reports_no_margin() {
        let tone = carrier(0.0, 0.0, 0.0, 4_096);
        let mut bare = EmissionMeter::new(RATE);
        bare.push(&tone);
        assert_eq!(bare.mask_margin(), None);
        let mut cornerless = EmissionMeter::new(RATE).with_mask(0.0, 100.0, []);
        cornerless.push(&tone);
        assert_eq!(cornerless.mask_margin(), None);
        let unfilled = land_mobile(EmissionMeter::new(RATE));
        assert_eq!(unfilled.mask_margin(), None);
        let mut silent = land_mobile(EmissionMeter::new(RATE));
        silent.push(&vec![Complex::new(0.0, 0.0); 4_096]);
        assert_eq!(silent.mask_margin(), None);
    }

    #[test]
    fn limits_run_straight_between_corners_and_step_where_two_meet() {
        let corners = [(0.0, 0.0), (100.0, 0.0), (100.0, -10.0), (300.0, -30.0)];
        assert_eq!(limit_at(&corners, 50.0), 0.0);
        assert_eq!(limit_at(&corners, 100.0), 0.0);
        assert!((limit_at(&corners, 200.0) - -20.0).abs() < 1e-9);
        assert_eq!(limit_at(&corners, 1_000.0), -30.0);
        assert_eq!(limit_at(&[(200.0, -5.0)], 10.0), -5.0);
    }
}
