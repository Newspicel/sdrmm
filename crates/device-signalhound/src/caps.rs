use sdrmm_wire::{
    Agc, AgcReach, ArgumentOption, Capabilities, Coherence, DcArtifact, Duplex, ExtraSetting,
    GainKind, GainStage, NoiseSource, Range, StreamScope,
};

use crate::model::{Family, Found, Reference};

pub const GAIN: &str = "GAIN";
pub const INPUT: &str = "RF";
pub const REFERENCE: &str = "frequency_reference";

/// The highest reference level the APIs take.
const LEVEL_MAX_DBM: f64 = 20.0;
/// The analyser is told its level in steps this wide, and the samples are scaled the rest of
/// the way, so most gain changes leave the stream running.
const LEVEL_STEP_DB: f64 = 5.0;

/// Measured on a BB60D and an SP145: below this the noise floor stops falling and a busy band
/// clips the ADC.
const fn level_min_dbm(family: Family) -> f64 {
    match family {
        Family::Sp => -20.0,
        Family::Bb | Family::Sm => -40.0,
    }
}

const RATE_MATCH_HZ: f64 = 1.0;

/// The widest filter the BB API manual gives for each halving of 40 MS/s.
const BB_BANDWIDTHS_HZ: [f64; 14] = [
    27e6, 17.8e6, 8e6, 3.75e6, 2e6, 1e6, 500e3, 250e3, 140e3, 65e3, 30e3, 15e3, 8e3, 4e3,
];
const SP_TOP_BANDWIDTH_HZ: f64 = 40e6;
const SM_TOP_BANDWIDTH_HZ: f64 = 41.5e6;
const SM_HALVED_BANDWIDTH_HZ: f64 = 38.4e6;

#[must_use]
pub const fn top_rate(family: Family) -> f64 {
    match family {
        Family::Bb => 40e6,
        Family::Sp => 61.44e6,
        Family::Sm => 50e6,
    }
}

const fn rate_count(family: Family) -> u32 {
    match family {
        Family::Bb | Family::Sp => 14,
        Family::Sm => 13,
    }
}

/// The narrowest share of any rate its filter passes.
const fn clean_fraction(family: Family) -> f64 {
    match family {
        Family::Bb => 0.675,
        Family::Sp => 0.65,
        Family::Sm => 0.768,
    }
}

#[must_use]
pub fn rate_for(family: Family, halvings: u32) -> f64 {
    top_rate(family) / f64::from(1u32 << halvings)
}

/// Every rate of the family's IQ stream, slowest first.
#[must_use]
pub fn rates(family: Family) -> Vec<f64> {
    (0..rate_count(family))
        .rev()
        .map(|halvings| rate_for(family, halvings))
        .collect()
}

#[must_use]
pub fn halvings_for(family: Family, rate: f64) -> Option<u32> {
    (0..rate_count(family))
        .find(|&halvings| (rate_for(family, halvings) - rate).abs() < RATE_MATCH_HZ)
}

#[must_use]
pub fn bandwidth_for(family: Family, halvings: u32) -> f64 {
    let divisor = f64::from(1u32 << halvings);
    match family {
        Family::Bb => BB_BANDWIDTHS_HZ[(halvings as usize).min(BB_BANDWIDTHS_HZ.len() - 1)],
        Family::Sp => SP_TOP_BANDWIDTH_HZ / divisor,
        Family::Sm if halvings == 0 => SM_TOP_BANDWIDTH_HZ,
        Family::Sm => SM_HALVED_BANDWIDTH_HZ / divisor,
    }
}

fn tuning(found: &Found) -> Range {
    let (min, max) = match found.family {
        Family::Bb if found.model == "BB60D" => (9e3, 6.4e9),
        Family::Bb => (9e3, 6e9),
        Family::Sp => (9e3, 15e9),
        Family::Sm if found.model.starts_with("SM435") => (100e3, 44.2e9),
        Family::Sm => (100e3, 20.6e9),
    };
    Range {
        min,
        max,
        step: None,
    }
}

/// A BB60A has no 10 MHz input.
#[must_use]
pub fn takes_external_reference(found: &Found) -> bool {
    found.model != "BB60A"
}

/// The receive gain the operator sees is the reference level turned around: lowering the level
/// the analyser treats as full scale raises everything below it.
#[must_use]
pub fn level_for_gain(gain_db: f64) -> f64 {
    -gain_db
}

/// The factor that puts a signal at the reference level at full scale. The APIs deliver samples
/// whose squared magnitude is the power in milliwatts.
#[must_use]
pub fn rx_scale(level_dbm: f64) -> f32 {
    10f64.powf(-level_dbm / 20.0) as f32
}

/// The level the analyser itself is set to for `level_dbm`: the next step at or above it.
#[must_use]
pub fn device_level(level_dbm: f64) -> f64 {
    ((level_dbm / LEVEL_STEP_DB).ceil() * LEVEL_STEP_DB).min(LEVEL_MAX_DBM)
}

fn gain(family: Family) -> GainStage {
    let range = Range {
        min: -LEVEL_MAX_DBM,
        max: -level_min_dbm(family),
        step: Some(1.0),
    };
    let mut stage = GainStage::new(GainKind::Tuner, range).with_agc(AgcReach::Never);
    stage.name = GAIN.to_string();
    stage
}

fn extras(found: &Found) -> Vec<ExtraSetting> {
    if !takes_external_reference(found) {
        return Vec::new();
    }
    vec![reference_setting()]
}

#[must_use]
pub fn reference_setting() -> ExtraSetting {
    let sources = [Reference::Internal, Reference::External]
        .into_iter()
        .map(|reference| ArgumentOption {
            value: reference.name().to_string(),
            label: Some(reference.label().to_string()),
        })
        .collect();
    ExtraSetting::choice(
        REFERENCE,
        "Frequency ref",
        sources,
        Reference::Internal.name(),
    )
}

#[must_use]
pub fn capabilities(found: &Found) -> Capabilities {
    Capabilities {
        freq_ranges: vec![tuning(found)],
        sample_rates: rates(found.family),
        sample_rate_ranges: Vec::new(),
        gains: vec![gain(found.family)],
        antennas: vec![INPUT.to_string()],
        bandwidths: Vec::new(),
        bandwidth_ranges: Vec::new(),
        bandwidth_auto: false,
        bias_tee: false,
        agc: Agc::None,
        extra: extras(found),
        ppm: false,
        duplex: Duplex::RxOnly,
        rx_streams: 1,
        tx_streams: 0,
        per_stream: StreamScope::default(),
        directional: None,
        dc_artifact: DcArtifact::Operator,
        hardware_sweep: false,
        coherence: Coherence::None,
        noise_source: NoiseSource::None,
        retune_keeps_phase: false,
        rx_inputs: Vec::new(),
        clean_fraction: Some(clean_fraction(found.family)),
        bank: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(family: Family, model: &str) -> Found {
        Found {
            family,
            serial: 1,
            model: model.to_string(),
        }
    }

    #[test]
    fn a_bb60_offers_fourteen_rates_up_to_40_megasamples() {
        let rates = rates(Family::Bb);
        assert_eq!(rates.len(), 14);
        assert_eq!(rates.first(), Some(&4882.8125));
        assert_eq!(rates.last(), Some(&40e6));
    }

    #[test]
    fn the_other_families_offer_rates_from_their_own_top() {
        assert_eq!(rates(Family::Sp).len(), 14);
        assert_eq!(rates(Family::Sp).first(), Some(&7500.0));
        assert_eq!(rates(Family::Sp).last(), Some(&61.44e6));
        assert_eq!(rates(Family::Sm).len(), 13);
        assert_eq!(rates(Family::Sm).last(), Some(&50e6));
    }

    #[test]
    fn a_rate_is_found_again_by_its_halvings() {
        for family in Family::ALL {
            for rate in rates(family) {
                let halvings = halvings_for(family, rate).expect("offered");
                assert_eq!(rate_for(family, halvings), rate);
            }
            assert_eq!(halvings_for(family, 1e6), None);
        }
    }

    #[test]
    fn every_filter_passes_at_least_the_clean_fraction_and_fits_its_rate() {
        for family in Family::ALL {
            for halvings in 0..rate_count(family) {
                let rate = rate_for(family, halvings);
                let bandwidth = bandwidth_for(family, halvings);
                assert!(bandwidth < rate, "{family:?} {halvings}");
                assert!(
                    bandwidth >= rate * clean_fraction(family) - 1.0,
                    "{family:?} {halvings}"
                );
            }
        }
    }

    #[test]
    fn each_model_tunes_its_own_range() {
        let top = |family, model| capabilities(&found(family, model)).freq_ranges[0].max;
        assert_eq!(top(Family::Bb, "BB60C"), 6e9);
        assert_eq!(top(Family::Bb, "BB60D"), 6.4e9);
        assert_eq!(top(Family::Sp, "SP145"), 15e9);
        assert_eq!(top(Family::Sm, "SM200B"), 20.6e9);
        assert_eq!(top(Family::Sm, "SM435B"), 44.2e9);
    }

    #[test]
    fn gain_is_the_reference_level_reversed() {
        let caps = capabilities(&found(Family::Bb, "BB60D"));
        let stage = caps.stage(GAIN).expect("gain stage");
        assert_eq!((stage.range.min, stage.range.max), (-20.0, 40.0));
        assert_eq!(level_for_gain(15.0), -15.0);
        let caps = capabilities(&found(Family::Sp, "SP145"));
        assert_eq!(caps.stage(GAIN).expect("gain stage").range.max, 20.0);
    }

    #[test]
    fn the_analyser_is_set_to_the_next_level_step_up() {
        assert_eq!(device_level(-20.0), -20.0);
        assert_eq!(device_level(-21.0), -20.0);
        assert_eq!(device_level(-24.9), -20.0);
        assert_eq!(device_level(-25.0), -25.0);
        assert_eq!(device_level(3.0), 5.0);
        assert_eq!(device_level(20.0), 20.0);
    }

    #[test]
    fn a_signal_at_the_reference_level_reads_as_full_scale() {
        let amplitude = 10f64.powf(-30.0 / 20.0);
        assert!((amplitude as f32 * rx_scale(-30.0) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn only_a_bb60a_lacks_the_reference_input() {
        assert!(capabilities(&found(Family::Bb, "BB60A")).extra.is_empty());
        for (family, model) in [
            (Family::Bb, "BB60C"),
            (Family::Sp, "SP145"),
            (Family::Sm, "SM200A"),
        ] {
            let caps = capabilities(&found(family, model));
            assert_eq!(caps.extra.len(), 1, "{model}");
            assert_eq!(caps.extra[0].name(), REFERENCE);
        }
    }

    #[test]
    fn the_analyser_only_receives() {
        let caps = capabilities(&found(Family::Sm, "SM200A"));
        assert_eq!(caps.duplex, Duplex::RxOnly);
        assert_eq!(caps.tx_streams, 0);
        assert_eq!(caps.antennas, vec![INPUT]);
    }
}
