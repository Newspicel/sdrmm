use sdrmm_device::{DeviceError, check_stream_settings};
use sdrmm_wire::{
    Agc, AgcReach, Capabilities, Coherence, DcArtifact, DeviceSettings, Duplex, GainKind,
    GainStage, GainValue, NoiseSource, Range, StreamScope,
};

use crate::stream::{Framing, Tuning};

pub const GAIN: &str = "GAIN";
const GAIN_MAX_DB: f64 = 140.0;
/// The highest centre a stream without a header may be labelled with; a header carries 48 bits.
const TOP_HZ: f64 = 281_474_976_710_655.0;

fn gain_stage() -> GainStage {
    let range = Range {
        min: 0.0,
        max: GAIN_MAX_DB,
        step: Some(1.0),
    };
    let mut stage = GainStage::new(GainKind::Other, range).with_agc(AgcReach::Never);
    stage.name = GAIN.to_string();
    stage
}

fn tuned(framing: Framing) -> (Range, f64, Option<f64>) {
    let span = |min: f64, max: f64| Range {
        min,
        max,
        step: None,
    };
    match framing {
        Framing::Packets(Some(Tuning {
            rate,
            center,
            bandwidth,
        })) => {
            let clean = (bandwidth > 0 && bandwidth <= rate)
                .then(|| f64::from(bandwidth) / f64::from(rate));
            let (center, half) = (center as f64, f64::from(rate) / 2.0);
            let heard = span((center - half).max(0.0), center + half);
            (heard, f64::from(rate), clean)
        }
        Framing::Packets(None) => (span(0.0, TOP_HZ), 0.0, None),
        Framing::Bare(bare) => (span(0.0, TOP_HZ), f64::from(bare.rate), None),
    }
}

/// A stream with a header runs at the rate it carries and reaches as far as it is heard, so a
/// decoder may sit anywhere in it; its centre stays the sender's. One without is labelled with
/// whatever centre the operator sets and runs at the rate its address names.
#[must_use]
pub fn capabilities(framing: Framing) -> Capabilities {
    let (centers, rate, clean_fraction) = tuned(framing);
    Capabilities {
        freq_ranges: vec![centers],
        sample_rates: vec![rate],
        sample_rate_ranges: Vec::new(),
        gains: vec![gain_stage()],
        antennas: Vec::new(),
        bandwidths: Vec::new(),
        bandwidth_ranges: Vec::new(),
        bandwidth_auto: false,
        bias_tee: false,
        agc: Agc::None,
        extra: Vec::new(),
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
        clean_fraction,
        bank: None,
    }
}

#[must_use]
pub fn gain(value_db: f64) -> GainValue {
    GainValue {
        stage: GAIN.to_string(),
        value_db,
    }
}

#[must_use]
pub fn settings(framing: Framing) -> DeviceSettings {
    let (_, rate, _) = tuned(framing);
    let center = match framing {
        Framing::Packets(Some(tuning)) => Some(tuning.center as f64),
        Framing::Packets(None) | Framing::Bare(_) => None,
    };
    DeviceSettings {
        center_hz: center,
        sample_rate: Some(rate),
        gains: vec![gain(0.0)],
        ..DeviceSettings::default()
    }
}

fn refuse_absent(delta: &DeviceSettings) -> Result<(), DeviceError> {
    let refused = if delta.bandwidth.is_some() {
        Some("bandwidth: the sender sets it".to_string())
    } else if delta.bias_tee == Some(true) {
        Some("bias_tee: a stream has none".to_string())
    } else if delta.ppm.is_some() {
        Some("ppm: the sender has the clock".to_string())
    } else if delta.agc.as_ref().is_some_and(|agc| agc.on) {
        Some("agc: a stream has none".to_string())
    } else if let Some(antenna) = &delta.antenna {
        Some(format!("antenna {antenna}"))
    } else {
        delta
            .extra
            .first()
            .map(|extra| format!("{}: not a setting of a stream", extra.name))
    };
    refused.map_or(Ok(()), |reason| Err(DeviceError::Unsupported(reason)))
}

/// Refuses what a stream does not have. The centre and the rate are never refused: the sender
/// has them, and a patch stored before it moved must still open.
pub fn validate(delta: &DeviceSettings, caps: &Capabilities) -> Result<(), DeviceError> {
    check_stream_settings(delta, caps)?;
    refuse_absent(delta)?;
    for gain in &delta.gains {
        let stage = caps
            .stage(&gain.stage)
            .ok_or_else(|| DeviceError::Unsupported(format!("gain stage {}", gain.stage)))?;
        if !stage.range.holds(gain.value_db) {
            return Err(DeviceError::Unsupported(format!(
                "{} gain {} dB is outside {}..{} dB",
                gain.stage, gain.value_db, stage.range.min, stage.range.max
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{proto::Coding, source::Bare};

    const FM: Framing = Framing::Packets(Some(Tuning {
        rate: 200_000,
        center: 100_800_000,
        bandwidth: 160_000,
    }));
    const BARE: Framing = Framing::Bare(Bare {
        coding: Coding::Cs16,
        rate: 2_000_000,
        skip: 0,
    });

    #[test]
    fn a_stream_with_a_header_reaches_as_far_as_it_is_heard() {
        let caps = capabilities(FM);
        assert_eq!(caps.sample_rates, [200_000.0]);
        assert_eq!(
            (caps.freq_ranges[0].min, caps.freq_ranges[0].max),
            (100.7e6, 100.9e6)
        );
        assert_eq!(caps.clean_fraction, Some(0.8));
        assert_eq!(caps.duplex, Duplex::RxOnly);
        let settings = settings(FM);
        assert_eq!(settings.center_hz, Some(100.8e6));
        assert_eq!(settings.sample_rate, Some(200_000.0));
        assert_eq!(settings.gain(GAIN), Some(0.0));
    }

    #[test]
    fn a_bandwidth_the_header_leaves_out_claims_no_clean_part() {
        let unsaid = Framing::Packets(Some(Tuning {
            rate: 200_000,
            center: 1,
            bandwidth: 0,
        }));
        let caps = capabilities(unsaid);
        assert_eq!(caps.clean_fraction, None);
        assert_eq!(caps.freq_ranges[0].min, 0.0, "no reach below zero");
    }

    #[test]
    fn a_stream_without_a_header_runs_at_its_named_rate_wherever_it_is_labelled() {
        let caps = capabilities(BARE);
        assert_eq!(caps.sample_rates, [2_000_000.0]);
        assert!(caps.freq_ranges[0].holds(5.8e9));
        assert_eq!(settings(BARE).center_hz, None);
    }

    #[test]
    fn what_a_stream_lacks_is_refused_and_tuning_never_is() {
        let caps = capabilities(FM);
        let moved = DeviceSettings {
            center_hz: Some(433e6),
            sample_rate: Some(1e6),
            gains: vec![gain(30.0)],
            ..DeviceSettings::default()
        };
        validate(&moved, &caps).expect("the sender has the tuner");
        for refused in [
            DeviceSettings {
                gains: vec![gain(141.0)],
                ..DeviceSettings::default()
            },
            DeviceSettings {
                bias_tee: Some(true),
                ..DeviceSettings::default()
            },
            DeviceSettings {
                antenna: Some("RX".to_string()),
                ..DeviceSettings::default()
            },
            DeviceSettings {
                ppm: Some(1.0),
                ..DeviceSettings::default()
            },
        ] {
            assert!(
                matches!(validate(&refused, &caps), Err(DeviceError::Unsupported(_))),
                "{refused:?}"
            );
        }
    }
}
