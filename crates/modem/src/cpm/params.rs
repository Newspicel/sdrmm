use std::fmt;

use super::mapping::Mapping;

/// Tolerance on a pulse's unit area.
const AREA_TOLERANCE: f64 = 1e-3;

const MIN_SPS: f64 = 2.0;

/// Why a waveform cannot be built, so values a plugin declares are refused rather than panic.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CpmParamsError {
    Index(f64),
    Deviation(f64),
    Baud(f64),
    TooFewSamplesPerSymbol(f64),
    PastNyquist { outer: f64, sps: f64 },
    EmptyPulse,
    PulseNotFinite,
    PulseNotUnitArea(f64),
}

impl fmt::Display for CpmParamsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Index(h) => write!(f, "modulation index must be positive, got {h}"),
            Self::Deviation(hz) => write!(f, "deviation must be positive, got {hz} Hz"),
            Self::Baud(baud) => write!(f, "baud must be positive, got {baud}"),
            Self::TooFewSamplesPerSymbol(sps) => {
                write!(f, "need at least two samples per symbol, got {sps}")
            }
            Self::PastNyquist { outer, sps } => write!(
                f,
                "outer deviation exceeds Nyquist: h·max_level = {outer} at {sps} samples/symbol"
            ),
            Self::EmptyPulse => write!(f, "frequency pulse must have taps"),
            Self::PulseNotFinite => write!(f, "frequency pulse taps must be finite"),
            Self::PulseNotUnitArea(area) => write!(
                f,
                "frequency pulse must be unit-area (pulse::Norm::Area), got Σ = {area}"
            ),
        }
    }
}

impl std::error::Error for CpmParamsError {}

#[derive(Clone, Debug)]
pub struct CpmParams {
    mapping: Mapping,
    h: f64,
    freq_pulse: Vec<f32>,
    sps: f64,
}

impl CpmParams {
    /// Panics on an invalid waveform: for built-in decoders, whose values are constants.
    #[must_use]
    pub fn from_h(mapping: Mapping, h: f64, freq_pulse: Vec<f32>, sps: f64) -> Self {
        Self::try_from_h(mapping, h, freq_pulse, sps).unwrap_or_else(|error| panic!("{error}"))
    }

    /// Panics on an invalid waveform: for built-in decoders, whose values are constants.
    #[must_use]
    pub fn from_deviation(
        mapping: Mapping,
        deviation_hz: f64,
        baud: f64,
        freq_pulse: Vec<f32>,
        sps: f64,
    ) -> Self {
        Self::try_from_deviation(mapping, deviation_hz, baud, freq_pulse, sps)
            .unwrap_or_else(|error| panic!("{error}"))
    }

    pub fn try_from_h(
        mapping: Mapping,
        h: f64,
        freq_pulse: Vec<f32>,
        sps: f64,
    ) -> Result<Self, CpmParamsError> {
        if !positive(h) {
            return Err(CpmParamsError::Index(h));
        }
        let enough_samples = sps.is_finite() && sps >= MIN_SPS;
        if !enough_samples {
            return Err(CpmParamsError::TooFewSamplesPerSymbol(sps));
        }
        let outer = h * f64::from(mapping.max_level());
        if outer >= sps {
            return Err(CpmParamsError::PastNyquist { outer, sps });
        }
        if freq_pulse.is_empty() {
            return Err(CpmParamsError::EmptyPulse);
        }
        if !freq_pulse.iter().all(|t| t.is_finite()) {
            return Err(CpmParamsError::PulseNotFinite);
        }
        let area = area(&freq_pulse);
        if !is_unit_area(area) {
            return Err(CpmParamsError::PulseNotUnitArea(area));
        }
        Ok(Self {
            mapping,
            h,
            freq_pulse,
            sps,
        })
    }

    pub fn try_from_deviation(
        mapping: Mapping,
        deviation_hz: f64,
        baud: f64,
        freq_pulse: Vec<f32>,
        sps: f64,
    ) -> Result<Self, CpmParamsError> {
        if !positive(deviation_hz) {
            return Err(CpmParamsError::Deviation(deviation_hz));
        }
        if !positive(baud) {
            return Err(CpmParamsError::Baud(baud));
        }
        let h = 2.0 * deviation_hz / (f64::from(mapping.max_level()) * baud);
        Self::try_from_h(mapping, h, freq_pulse, sps)
    }

    #[must_use]
    pub fn mapping(&self) -> &Mapping {
        &self.mapping
    }

    #[must_use]
    pub fn h(&self) -> f64 {
        self.h
    }

    #[must_use]
    pub fn freq_pulse(&self) -> &[f32] {
        &self.freq_pulse
    }

    #[must_use]
    pub fn sps(&self) -> f64 {
        self.sps
    }
}

fn positive(value: f64) -> bool {
    value.is_finite() && value > 0.0
}

fn area(taps: &[f32]) -> f64 {
    taps.iter().map(|&t| f64::from(t)).sum()
}

fn is_unit_area(area: f64) -> bool {
    (area - 1.0).abs() < AREA_TOLERANCE
}

/// Asserts `taps` sums to one, as `pulse::Norm::Area` builds it.
pub(super) fn assert_unit_area(taps: &[f32], name: &str) {
    let area = area(taps);
    assert!(
        is_unit_area(area),
        "{name} must be unit-area (pulse::Norm::Area), got Σ = {area}"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pulse::{self, Norm};

    fn dmr_mapping() -> Mapping {
        Mapping::new(vec![1.0, 3.0, -1.0, -3.0])
    }
    #[test]
    fn deviation_conversion_reproduces_the_documented_formula() {
        let p = CpmParams::from_deviation(
            dmr_mapping(),
            1_944.0,
            4_800.0,
            pulse::root_raised_cosine(10.0, 0.2, 8, Norm::Area),
            10.0,
        );
        assert!((p.h() - 0.27).abs() < 1e-12, "h = {}", p.h());
        let ais = CpmParams::from_deviation(
            Mapping::natural(2),
            2_400.0,
            9_600.0,
            pulse::gaussian_freq(5.0, 0.4, 3, Norm::Area),
            5.0,
        );
        assert!((ais.h() - 0.5).abs() < 1e-12);
    }

    #[test]
    #[should_panic(expected = "unit-area")]
    fn an_energy_normalised_pulse_is_rejected() {
        let _ = CpmParams::from_h(
            Mapping::natural(2),
            0.5,
            pulse::rect(8.0, Norm::Energy),
            8.0,
        );
    }

    #[test]
    #[should_panic(expected = "Nyquist")]
    fn a_deviation_past_nyquist_is_rejected() {
        let _ = CpmParams::from_h(Mapping::natural(4), 4.0, pulse::rect(8.0, Norm::Area), 8.0);
    }

    fn refusal(made: Result<CpmParams, CpmParamsError>) -> CpmParamsError {
        made.expect_err("an invalid waveform is refused")
    }

    #[test]
    fn an_invalid_index_or_rate_is_refused_without_a_panic() {
        let binary = || Mapping::natural(2);
        let rect = || pulse::rect(8.0, Norm::Area);
        for h in [0.0, -0.5, f64::NAN, f64::INFINITY] {
            assert!(matches!(
                refusal(CpmParams::try_from_h(binary(), h, rect(), 8.0)),
                CpmParamsError::Index(_)
            ));
        }
        for sps in [1.5, f64::NAN, f64::INFINITY] {
            assert!(matches!(
                refusal(CpmParams::try_from_h(binary(), 0.5, rect(), sps)),
                CpmParamsError::TooFewSamplesPerSymbol(_)
            ));
        }
        assert!(matches!(
            refusal(CpmParams::try_from_h(Mapping::natural(4), 4.0, rect(), 8.0)),
            CpmParamsError::PastNyquist { .. }
        ));
        for deviation in [0.0, f64::NAN] {
            assert!(matches!(
                refusal(CpmParams::try_from_deviation(
                    binary(),
                    deviation,
                    4_800.0,
                    rect(),
                    8.0
                )),
                CpmParamsError::Deviation(_)
            ));
        }
        assert!(matches!(
            refusal(CpmParams::try_from_deviation(
                binary(),
                1_200.0,
                0.0,
                rect(),
                8.0
            )),
            CpmParamsError::Baud(_)
        ));
    }

    #[test]
    fn an_invalid_pulse_is_refused_without_a_panic() {
        let binary = || Mapping::natural(2);
        assert_eq!(
            refusal(CpmParams::try_from_h(binary(), 0.5, Vec::new(), 8.0)),
            CpmParamsError::EmptyPulse
        );
        assert_eq!(
            refusal(CpmParams::try_from_h(binary(), 0.5, vec![f32::NAN; 8], 8.0)),
            CpmParamsError::PulseNotFinite
        );
        assert!(matches!(
            refusal(CpmParams::try_from_h(
                binary(),
                0.5,
                pulse::rect(8.0, Norm::Energy),
                8.0
            )),
            CpmParamsError::PulseNotUnitArea(_)
        ));
    }

    #[test]
    fn a_valid_waveform_is_built() {
        let made =
            CpmParams::try_from_h(Mapping::natural(2), 0.5, pulse::rect(8.0, Norm::Area), 8.0)
                .expect("a valid waveform");
        assert_eq!(made.h(), 0.5);
        assert_eq!(made.sps(), 8.0);
    }
}
