use super::*;

fn pointing() -> SkyPointing {
    SkyPointing {
        azimuth_deg: 343.6,
        elevation_deg: 24.1,
        ra_deg: 350.85,
        dec_deg: 58.815,
        longitude_deg: 111.73,
        latitude_deg: -2.13,
    }
}

fn reading() -> SkyReading {
    SkyReading {
        frequency_hz: 1_420.4e6,
        bandwidth_hz: 2.4e6,
        rest_hz: HYDROGEN_LINE_HZ,
        integration_s: 60.0,
        unit: SkyUnit::Kelvin,
        power_dbfs: -31.25,
        continuum: Some(2.5),
        peak: Some(35.2),
        velocity_km_s: Some(-45.3),
        integral: Some(1_250.0),
        noise: Some(0.4),
        system_k: Some(120.0),
        lsr: true,
        pointing: Some(pointing()),
    }
}

#[test]
fn the_defaults_listen_for_hydrogen_overhead() {
    let params = SpectrometerParams::default();
    assert!(params.valid());
    assert_eq!(params.rest_hz, HYDROGEN_LINE_HZ);
    assert_eq!(params.elevation_deg, 90.0);
}

#[test]
fn nonsense_settings_are_refused() {
    let base = SpectrometerParams::default();
    for bad in [
        SpectrometerParams {
            integration_s: 0,
            ..base
        },
        SpectrometerParams {
            bandwidth_hz: Some(0),
            ..base
        },
        SpectrometerParams {
            rest_hz: 0.0,
            ..base
        },
        SpectrometerParams {
            rest_hz: f64::NAN,
            ..base
        },
        SpectrometerParams {
            window_km_s: 0.0,
            ..base
        },
        SpectrometerParams {
            baseline_order: MAX_BASELINE_ORDER + 1,
            ..base
        },
        SpectrometerParams { hot_k: 5.0, ..base },
        SpectrometerParams {
            system_k: Some(0.0),
            ..base
        },
        SpectrometerParams {
            azimuth_deg: 360.0,
            ..base
        },
        SpectrometerParams {
            elevation_deg: 91.0,
            ..base
        },
    ] {
        assert!(!bad.valid(), "{bad:?}");
    }
}

#[test]
fn empty_settings_take_the_defaults() {
    let node: SpectrometerNode = serde_json::from_str("{}").unwrap();
    assert_eq!(node, SpectrometerNode::default());
    let text = serde_json::to_string(&node).unwrap();
    assert!(!text.contains("bandwidth_hz"), "{text}");
    assert!(!text.contains("system_k"), "{text}");
}

#[test]
fn every_form_field_is_a_setting() {
    let stored = serde_json::to_value(SpectrometerParams {
        bandwidth_hz: Some(1),
        system_k: Some(1.0),
        ..SpectrometerParams::default()
    })
    .unwrap();
    for field in SpectrometerParams::form() {
        assert!(stored.get(&field.key).is_some(), "{}", field.key);
    }
}

#[test]
fn the_line_presets_start_with_hydrogen() {
    assert_eq!(line_name(HYDROGEN_LINE_HZ), "Hydrogen");
    assert_eq!(line_name(1_665.401_8e6), "OH 1665");
}

#[test]
fn an_idle_spectrometer_keeps_every_readout_row() {
    let idle = SpectrometerStatus::default().with_readouts();
    let live = SpectrometerStatus {
        reading: Some(reading()),
        lost_frames: 3,
        ..SpectrometerStatus::default()
    }
    .with_readouts();
    assert_eq!(idle.readouts.len(), 11);
    assert_eq!(live.readouts.len(), idle.readouts.len());
}

#[test]
fn a_reading_leads_with_where_and_what() {
    let view = reading().present(&EventKind::SKY);
    assert_eq!(view.summary, "111.7° -2.1°: 35.2 K at -45.3 km/s");
    assert_eq!(view.field("integral"), text_of("1250.0 K km/s").as_ref());
    assert_eq!(
        view.field("velocity"),
        number(Some(-45.3), Unit::KilometresPerSecond, 1).as_ref()
    );
}

#[test]
fn a_reading_without_a_line_falls_back_to_its_power() {
    let bare = SkyReading {
        power_dbfs: -40.5,
        ..SkyReading::default()
    };
    assert_eq!(bare.present(&EventKind::SKY).summary, "-40.5 dBFS");
}

#[test]
fn a_ratio_reading_shows_percent() {
    let ratio = SkyReading {
        unit: SkyUnit::Ratio,
        peak: Some(0.05),
        velocity_km_s: Some(10.0),
        integral: Some(2.0),
        ..SkyReading::default()
    };
    let view = ratio.present(&EventKind::SKY);
    assert_eq!(view.summary, "5.0 % at 10.0 km/s");
    assert_eq!(view.field("integral"), text_of("200.0 % km/s").as_ref());
}

#[test]
fn a_reading_round_trips() {
    let text = serde_json::to_string(&reading()).unwrap();
    assert_eq!(
        serde_json::from_str::<SkyReading>(&text).unwrap(),
        reading()
    );
}
