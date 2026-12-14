use sdrmm_wire::HYDROGEN_LINE_HZ;

use super::*;

const BINS: usize = 4_096;
const SPAN_HZ: f64 = 2_400_000.0;
const LINE_KM_S: f64 = -30.0;
const LINE_WIDTH_KM_S: f64 = 10.0;
const LINE_HEIGHT: f64 = 0.1;
const RECEIVER_K: f64 = 100.0;

fn settings() -> SpectrometerParams {
    SpectrometerParams::default()
}

fn band() -> Band {
    Band::of(HYDROGEN_LINE_HZ, SPAN_HZ, BINS, &settings()).expect("a band")
}

fn passband(bin: usize) -> f64 {
    let across = (bin as f64 - BINS as f64 / 2.0) / BINS as f64;
    1e-6 * (1.0 + 0.3 * (std::f64::consts::PI * across).cos())
}

fn line(band: &Band, bin: usize) -> f64 {
    let km_s = radio_velocity_km_s(HYDROGEN_LINE_HZ, band.hz(bin as f64));
    LINE_HEIGHT * (-((km_s - LINE_KM_S) / LINE_WIDTH_KM_S).powi(2) / 2.0).exp()
}

fn off() -> Load {
    Load {
        band: band(),
        mean: (0..BINS).map(passband).collect(),
    }
}

fn hot() -> Load {
    let settings = settings();
    let y = (RECEIVER_K + settings.hot_k) / (RECEIVER_K + settings.cold_k);
    Load {
        band: band(),
        mean: (0..BINS).map(|bin| passband(bin) * y).collect(),
    }
}

fn on_source() -> Capture {
    let band = band();
    Capture {
        band,
        mean: (0..BINS)
            .map(|bin| passband(bin) * (1.0 + line(&band, bin)))
            .collect(),
        seconds: 60.0,
        started: jiff::Timestamp::UNIX_EPOCH,
        look: None,
    }
}

#[test]
fn the_band_is_the_whole_lane_unless_narrowed() {
    let whole = band();
    assert_eq!((whole.first, whole.bins), (0, BINS));
    assert!((whole.centre_hz() - HYDROGEN_LINE_HZ).abs() < 1e-3);
    assert!((whole.width_hz() - SPAN_HZ).abs() < 1e-6);
    let narrow = SpectrometerParams {
        offset_hz: 300_000,
        bandwidth_hz: Some(600_000),
        ..settings()
    };
    let part = Band::of(HYDROGEN_LINE_HZ, SPAN_HZ, BINS, &narrow).expect("a band");
    assert_eq!(part.range(), 2_048..3_072);
    assert!((part.centre_hz() - (HYDROGEN_LINE_HZ + 300_000.0)).abs() < 1.0);
}

#[test]
fn a_band_outside_the_lane_is_none() {
    let beyond = SpectrometerParams {
        offset_hz: 5_000_000,
        bandwidth_hz: Some(100_000),
        ..settings()
    };
    assert_eq!(Band::of(HYDROGEN_LINE_HZ, SPAN_HZ, BINS, &beyond), None);
    assert_eq!(Band::of(HYDROGEN_LINE_HZ, 0.0, BINS, &settings()), None);
    assert_eq!(Band::of(HYDROGEN_LINE_HZ, SPAN_HZ, 0, &settings()), None);
}

#[test]
fn a_reference_brings_out_the_line_as_a_ratio() {
    let reference = off();
    let loads = Loads {
        reference: Some(&reference),
        hot: None,
    };
    let measured = on_source().measure(&settings(), loads);
    let reading = measured.reading;
    assert_eq!(reading.unit, SkyUnit::Ratio);
    assert_eq!(measured.waiting, None);
    let peak = reading.peak.expect("a peak");
    assert!((peak - LINE_HEIGHT).abs() < 2e-3, "{peak}");
    let velocity = reading.velocity_km_s.expect("a velocity");
    assert!((velocity - LINE_KM_S).abs() < 0.2, "{velocity}");
    let area = LINE_HEIGHT * LINE_WIDTH_KM_S * (2.0 * std::f64::consts::PI).sqrt();
    let integral = reading.integral.expect("an area");
    assert!((integral - area).abs() < 0.03, "{integral} against {area}");
    assert!(reading.noise.expect("noise") < 1e-3);
    assert!(!reading.lsr);
    assert_eq!(measured.spectrum.values.len(), BINS);
}

#[test]
fn a_hot_load_turns_the_ratio_into_kelvin() {
    let (reference, hot) = (off(), hot());
    let loads = Loads {
        reference: Some(&reference),
        hot: Some(&hot),
    };
    let reading = on_source().measure(&settings(), loads).reading;
    let system_k = RECEIVER_K + settings().cold_k;
    assert_eq!(reading.unit, SkyUnit::Kelvin);
    assert!((reading.system_k.expect("tsys") - system_k).abs() < 1e-6);
    let peak = reading.peak.expect("a peak");
    assert!((peak - LINE_HEIGHT * system_k).abs() < 0.3, "{peak}");
}

#[test]
fn a_typed_system_temperature_wins_over_the_loads() {
    let typed = SpectrometerParams {
        system_k: Some(200.0),
        ..settings()
    };
    let reading = on_source().measure(&typed, Loads::default()).reading;
    assert_eq!(reading.unit, SkyUnit::Kelvin);
    assert_eq!(reading.system_k, Some(200.0));
    assert_eq!(reading.continuum, None);
}

#[test]
fn a_load_from_another_band_is_left_out() {
    let mut reference = off();
    reference.band.first_hz += 1_000.0;
    let loads = Loads {
        reference: Some(&reference),
        hot: None,
    };
    assert!(loads.on(&band()).reference.is_none());
    assert_eq!(
        on_source().measure(&settings(), loads).reading.continuum,
        None
    );
}

#[test]
fn the_velocity_axis_moves_to_the_local_standard_of_rest() {
    let mut capture = on_source();
    capture.look = Some(Look {
        pointing: SkyPointing {
            azimuth_deg: 0.0,
            elevation_deg: 90.0,
            ra_deg: 0.0,
            dec_deg: 52.0,
            longitude_deg: 120.0,
            latitude_deg: -10.0,
        },
        lsr_km_s: 12.5,
        site: Observer {
            latitude_deg: 52.0,
            longitude_deg: 13.0,
            altitude_m: 0.0,
        },
    });
    let reference = off();
    let loads = Loads {
        reference: Some(&reference),
        hot: None,
    };
    let measured = capture.measure(&settings(), loads);
    let velocity = measured.reading.velocity_km_s.expect("a velocity");
    assert!((velocity - (LINE_KM_S + 12.5)).abs() < 0.2, "{velocity}");
    assert!(measured.reading.lsr && measured.spectrum.lsr);
    assert!(measured.reading.pointing.is_some());
}

#[test]
fn the_line_window_brackets_the_rest_frequency() {
    let spectrum = on_source().measure(&settings(), Loads::default()).spectrum;
    let km_s = |bin: u32| spectrum.first_km_s + f64::from(bin) * spectrum.step_km_s;
    assert!(spectrum.step_km_s < 0.0);
    assert!((km_s(spectrum.line_from) - 150.0).abs() < 0.2);
    assert!((km_s(spectrum.line_to - 1) + 150.0).abs() < 0.2);
}

#[test]
fn a_window_wider_than_the_band_waits_instead_of_guessing() {
    let wide = SpectrometerParams {
        window_km_s: 1_000.0,
        ..settings()
    };
    let measured = on_source().measure(&wide, Loads::default());
    assert_eq!(measured.waiting, Some(TOO_NARROW));
    assert!(measured.spectrum.values.is_empty());
    assert_eq!(measured.reading.peak, None);
    assert!(measured.reading.power_dbfs.is_finite());
}

#[test]
fn a_line_outside_the_band_leaves_a_flat_spectrum_without_a_peak() {
    let elsewhere = SpectrometerParams {
        rest_hz: 1_665.401_8e6,
        ..settings()
    };
    let measured = on_source().measure(&elsewhere, Loads::default());
    assert_eq!(measured.reading.peak, None);
    assert_eq!(measured.spectrum.values.len(), BINS);
    assert_eq!(measured.spectrum.line_from, measured.spectrum.line_to);
}

#[test]
fn the_preview_thins_the_spectrum_and_keeps_its_axes() {
    let full = on_source().measure(&settings(), Loads::default()).spectrum;
    let thin = preview(&full);
    assert_eq!(thin.values.len(), 1_024);
    assert!((thin.step_hz - full.step_hz * 4.0).abs() < 1e-9);
    let last = |spectrum: &SkySpectrum| {
        spectrum.first_hz + (spectrum.values.len() as f64 - 1.0) * spectrum.step_hz
    };
    assert!(
        (f64::midpoint(thin.first_hz, last(&thin)) - f64::midpoint(full.first_hz, last(&full)))
            .abs()
            < 1e-3
    );
    assert_eq!(thin.line_from, full.line_from / 4);
    let small = SkySpectrum {
        values: vec![Some(1.0); 10],
        ..full
    };
    assert_eq!(preview(&small), small);
}
