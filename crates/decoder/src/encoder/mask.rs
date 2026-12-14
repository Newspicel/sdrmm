//! Emission masks an encoder declares, after Rec. ITU-R SM.1541-7 (09/2024), "Unwanted
//! emissions in the out-of-band domain". Every mask is advisory: it shows where a signal
//! splatters, and claims no regulatory compliance.

use sdrmm_dsp::EmissionMeter;
use sdrmm_wire::{EmissionMask, MaskPoint};

/// The share of the necessary bandwidth each level is measured over, SM.1541 § 1.4.
const REFERENCE_SHARE: f64 = 0.01;

/// The amateur masks' reference bandwidth below 30 MHz, SM.1541 Annex 9, Figure 41.
const AMATEUR_REFERENCE_HZ: f64 = 100.0;

/// Below this necessary bandwidth an amateur mask spans SM.1539's `B_L` instead, which is 4 kHz
/// from 150 kHz to 30 MHz (SM.1541 Annex 9, under Figure 41).
const AMATEUR_NARROWEST_HZ: f64 = 4_000.0;

/// Where the out-of-band domain ends and the spurious domain starts, as a share of the
/// necessary bandwidth from the centre.
const SPURIOUS_BOUNDARY: f64 = 2.5;

fn scaled(corners: &[(f64, f64)], width_hz: f64) -> Vec<MaskPoint> {
    corners
        .iter()
        .map(|&(share, limit_db)| MaskPoint {
            offset_hz: share * width_hz,
            limit_db,
        })
        .collect()
}

/// The generic out-of-band limit of SM.1541 Annex 5 § 3, 40 log(F/50 + 1) dBsd below the
/// in-band peak, F the offset from the band edge in percent of the necessary bandwidth, out to
/// the spurious boundary. What an encoder that declares no mask of its own is held to.
#[must_use]
pub fn generic_mask(width_hz: f64) -> EmissionMask {
    let mut corners = vec![(0.0, 0.0)];
    corners.extend(
        [0.5, 0.75, 1.0, 1.5, 2.0, SPURIOUS_BOUNDARY].map(|share: f64| {
            let percent_past_edge = (share - 0.5) * 100.0;
            (share, 0.0 - 40.0 * (percent_past_edge / 50.0 + 1.0).log10())
        }),
    );
    EmissionMask {
        center_hz: 0.0,
        reference_hz: REFERENCE_SHARE * width_hz,
        points: scaled(&corners, width_hz),
    }
}

/// SM.1541 Annex 10, Table 33: the mask for 12.5 kHz land mobile channels, its break points
/// taken as shares of `channel_hz` so a 25 kHz channel scales with it.
#[must_use]
pub fn land_mobile_mask(channel_hz: f64) -> EmissionMask {
    let corners = [
        (0.0, 0.0),
        (0.5, 0.0),
        (0.5, -3.5),
        (0.78, -29.0),
        (SPURIOUS_BOUNDARY, -29.0),
    ];
    EmissionMask {
        center_hz: 0.0,
        reference_hz: REFERENCE_SHARE * channel_hz,
        points: scaled(&corners, channel_hz),
    }
}

/// SM.1541 Annex 9, Figures 41 and 43: the amateur mask around an emission `necessary_hz`
/// wide whose centre sits `center_hz` from the carrier, above 30 MHz at 1 W mean power.
#[must_use]
pub fn amateur_mask(necessary_hz: f64, center_hz: f64) -> EmissionMask {
    let corners = [
        (0.0, 0.0),
        (0.5, 0.0),
        (0.5, -10.0),
        (1.2, -10.0),
        (1.2, -31.0),
        (2.25, -31.0),
        (2.25, -38.0),
    ];
    EmissionMask {
        center_hz,
        reference_hz: AMATEUR_REFERENCE_HZ,
        points: scaled(&corners, necessary_hz.max(AMATEUR_NARROWEST_HZ)),
    }
}

/// A meter at `rate` that judges what it is shown against `mask`.
#[must_use]
pub fn mask_meter(rate: f64, mask: &EmissionMask) -> EmissionMeter {
    EmissionMeter::new(rate).with_mask(
        mask.center_hz,
        mask.reference_hz,
        mask.points
            .iter()
            .map(|point| (point.offset_hz, point.limit_db)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limit_at(mask: &EmissionMask, offset_hz: f64) -> f64 {
        mask.points
            .iter()
            .rev()
            .find(|point| point.offset_hz <= offset_hz)
            .map_or(0.0, |point| point.limit_db)
    }

    #[test]
    fn the_generic_mask_falls_40_log_from_the_band_edge() {
        let mask = generic_mask(10_000.0);
        assert_eq!(mask.reference_hz, 100.0);
        assert_eq!(limit_at(&mask, 4_000.0), 0.0);
        assert!(mask.points[1].limit_db.is_sign_positive());
        assert!((limit_at(&mask, 10_000.0) - -12.04).abs() < 0.01);
        assert!((limit_at(&mask, 25_000.0) - -27.96).abs() < 0.01);
    }

    #[test]
    fn the_land_mobile_mask_scales_with_its_channel() {
        let narrow = land_mobile_mask(12_500.0);
        assert_eq!(narrow.points[2].offset_hz, 6_250.0);
        assert_eq!(narrow.points[3].offset_hz, 9_750.0);
        let wide = land_mobile_mask(25_000.0);
        assert_eq!(wide.points[3].offset_hz, 19_500.0);
        assert_eq!(wide.reference_hz, 250.0);
    }

    #[test]
    fn a_narrow_amateur_emission_is_held_to_four_kilohertz() {
        let mask = amateur_mask(2_600.0, 1_400.0);
        assert_eq!(mask.center_hz, 1_400.0);
        assert_eq!(mask.points[1].offset_hz, 2_000.0);
        assert_eq!(limit_at(&mask, 9_000.0), -38.0);
        assert_eq!(amateur_mask(10_000.0, 0.0).points[1].offset_hz, 5_000.0);
    }
}
