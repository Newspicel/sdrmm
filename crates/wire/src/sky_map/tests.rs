use super::*;

fn reading(longitude_deg: f64, latitude_deg: f64, integral: f64, seconds: f64) -> SkyReading {
    SkyReading {
        integration_s: seconds,
        unit: SkyUnit::Kelvin,
        power_dbfs: -30.0,
        integral: Some(integral),
        peak: Some(integral / 10.0),
        pointing: Some(SkyPointing {
            azimuth_deg: 0.0,
            elevation_deg: 45.0,
            ra_deg: 10.0,
            dec_deg: 20.0,
            longitude_deg,
            latitude_deg,
        }),
        ..SkyReading::default()
    }
}

#[test]
fn the_grid_covers_the_sphere() {
    let params = SkyMapParams::default();
    assert!(params.valid());
    assert_eq!((params.columns(), params.rows()), (72, 36));
    assert_eq!(params.slot(0.0, -90.0), (0, 0));
    assert_eq!(params.slot(359.9, 90.0), (71, 35));
    assert_eq!(params.slot(-0.1, 0.0), (71, 18));
    assert_eq!(params.slot(720.0, 200.0), (0, 35));
    assert_eq!(params.centre(0, 18), (2.5, 2.5));
}

#[test]
fn only_listed_cell_sizes_are_valid() {
    for cell_deg in SKY_MAP_CELLS_DEG {
        let params = SkyMapParams {
            cell_deg,
            ..SkyMapParams::default()
        };
        assert!(params.valid());
        assert_eq!(f64::from(params.columns()) * cell_deg, 360.0);
        assert_eq!(f64::from(params.rows()) * cell_deg, 180.0);
    }
    for cell_deg in [0.0, 7.0, f64::NAN] {
        assert!(
            !SkyMapParams {
                cell_deg,
                ..SkyMapParams::default()
            }
            .valid()
        );
    }
}

#[test]
fn readings_in_one_cell_average_by_their_time() {
    let chart = SkyMapParams::default().chart(&[
        reading(111.0, -2.0, 100.0, 60.0),
        reading(112.0, -1.0, 400.0, 20.0),
        reading(200.0, 30.0, 50.0, 60.0),
    ]);
    assert_eq!(chart.cells.len(), 2);
    assert_eq!(chart.left_out, 0);
    let galaxy = chart.cells[0];
    assert_eq!((galaxy.longitude_deg, galaxy.latitude_deg), (112.5, -2.5));
    assert!((galaxy.value - 175.0).abs() < 1e-9, "{galaxy:?}");
    assert_eq!((galaxy.seconds, galaxy.readings), (80.0, 2));
}

#[test]
fn the_frame_picks_which_coordinates_bin() {
    let params = SkyMapParams {
        frame: SkyFrame::Equatorial,
        ..SkyMapParams::default()
    };
    let chart = params.chart(&[reading(111.0, -2.0, 100.0, 60.0)]);
    assert_eq!(
        (chart.cells[0].longitude_deg, chart.cells[0].latitude_deg),
        (12.5, 22.5)
    );
}

#[test]
fn readings_that_cannot_be_placed_or_mixed_are_left_out() {
    let unpointed = SkyReading {
        pointing: None,
        ..reading(0.0, 0.0, 1.0, 60.0)
    };
    let ratio = SkyReading {
        unit: SkyUnit::Ratio,
        ..reading(0.0, 0.0, 1.0, 60.0)
    };
    let no_line = SkyReading {
        integral: None,
        ..reading(0.0, 0.0, 1.0, 60.0)
    };
    let kept = reading(50.0, 0.0, 9.0, 60.0);
    let chart = SkyMapParams::default().chart(&[unpointed, ratio, no_line, kept]);
    assert_eq!(chart.cells.len(), 1);
    assert_eq!(chart.left_out, 3);
    assert_eq!(chart.unit, SkyUnit::Kelvin);
}

#[test]
fn power_maps_readings_of_any_calibration() {
    let params = SkyMapParams {
        quantity: SkyQuantity::Power,
        ..SkyMapParams::default()
    };
    let ratio = SkyReading {
        unit: SkyUnit::Ratio,
        ..reading(0.0, 0.0, 1.0, 60.0)
    };
    let chart = params.chart(&[ratio, reading(0.0, 0.0, 1.0, 60.0)]);
    assert_eq!(chart.cells[0].readings, 2);
    assert_eq!(chart.cells[0].value, -30.0);
    assert_eq!(SkyQuantity::Power.unit_label(SkyUnit::Ratio), "dBFS");
}

#[test]
fn a_ratio_map_shows_percent() {
    let ratio = SkyReading {
        unit: SkyUnit::Ratio,
        ..reading(0.0, 0.0, 0.5, 60.0)
    };
    let status = SkyMapStatus::of("map", &SkyMapParams::default(), &[ratio]);
    assert_eq!(status.unit, "% km/s");
    assert_eq!(status.cells[0].value, 50.0);
}

#[test]
fn an_empty_map_keeps_every_readout_row() {
    let empty = SkyMapStatus::of("map", &SkyMapParams::default(), &[]).with_readouts();
    assert_eq!(empty.readouts.len(), 4);
    let filled = SkyMapStatus::of(
        "map",
        &SkyMapParams::default(),
        &[reading(111.0, -2.0, 100.0, 60.0)],
    )
    .with_readouts();
    assert_eq!(filled.readouts.len(), 4);
    assert_eq!(filled.peak().map(|cell| cell.value), Some(100.0));
}

#[test]
fn every_form_field_is_a_setting() {
    let stored = serde_json::to_value(SkyMapParams::default()).unwrap();
    for field in SkyMapParams::form() {
        assert!(stored.get(&field.key).is_some(), "{}", field.key);
    }
}
