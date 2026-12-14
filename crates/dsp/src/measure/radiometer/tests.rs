use super::*;

const BINS: usize = 512;
const LINE: Range<usize> = 200..312;

fn passband(bin: usize) -> f64 {
    let x = bin as f64 / BINS as f64 - 0.5;
    4.0 * (1.0 - 0.8 * x * x + 0.3 * x)
}

fn hydrogen(bin: usize) -> f64 {
    let off = (bin as f64 - 256.0) / 12.0;
    0.05 * (-0.5 * off * off).exp()
}

fn on_source() -> Vec<f64> {
    (0..BINS)
        .map(|bin| passband(bin) * (1.0 + hydrogen(bin)))
        .collect()
}

fn off_source() -> Vec<f64> {
    (0..BINS).map(passband).collect()
}

/// Scatter spread evenly over a hundredth either side of zero.
fn scatter(bins: usize) -> Vec<f64> {
    (0..bins)
        .map(|bin| ((bin * 37 % 101) as f64 / 100.0 - 0.5) * 0.02)
        .collect()
}

const SCATTER_SIGMA: f64 = MAD_TO_SIGMA * 0.005;

#[test]
fn frames_average_as_power() {
    let mut integration = Integration::new(2);
    assert!(integration.add_db(&[0.0, -10.0]));
    assert!(integration.add_db(&[-10.0, -10.0]));
    let mean = integration.mean();
    assert!((mean[0] - 0.55).abs() < 1e-9, "{mean:?}");
    assert!((mean[1] - 0.1).abs() < 1e-9, "{mean:?}");
    assert_eq!(integration.frames(), 2);
}

#[test]
fn a_bin_without_a_measurement_is_left_out_of_its_mean() {
    let mut integration = Integration::new(2);
    integration.add_db(&[0.0, f32::NAN]);
    integration.add_db(&[0.0, -10.0]);
    integration.add_db(&[f32::NAN, f32::NAN]);
    let mean = integration.mean();
    assert!((mean[0] - 1.0).abs() < 1e-9, "{mean:?}");
    assert!((mean[1] - 0.1).abs() < 1e-9, "{mean:?}");
    assert!(Integration::new(1).mean()[0].is_nan());
}

#[test]
fn a_frame_of_another_size_is_refused() {
    let mut integration = Integration::new(4);
    assert!(!integration.add_db(&[0.0; 3]));
    assert_eq!(integration.frames(), 0);
}

#[test]
fn clearing_starts_the_integration_again() {
    let mut integration = Integration::new(1);
    integration.add_db(&[0.0]);
    integration.clear();
    assert_eq!(integration.frames(), 0);
    assert!(integration.mean()[0].is_nan());
}

#[test]
fn rebinning_averages_runs_of_bins() {
    assert_eq!(rebin(&[1.0, 3.0, 5.0, 7.0, 9.0], 2), [2.0, 6.0, 9.0]);
    assert_eq!(rebin(&[1.0, f64::NAN, 4.0], 2), [1.0, 4.0]);
    assert!(rebin(&[f64::NAN, f64::NAN], 2)[0].is_nan());
}

#[test]
fn hot_and_cold_loads_give_the_system_temperature() {
    let receiver_k = 60.0;
    let hot: Vec<f64> = (0..BINS)
        .map(|bin| passband(bin) * (receiver_k + 290.0))
        .collect();
    let cold: Vec<f64> = (0..BINS)
        .map(|bin| passband(bin) * (receiver_k + 10.0))
        .collect();
    let system = system_temperature_k(&hot, &cold, 290.0, 10.0);
    assert!(
        system.is_some_and(|kelvin| (kelvin - 70.0).abs() < 1e-6),
        "{system:?}"
    );
}

#[test]
fn loads_that_do_not_differ_give_no_temperature() {
    let flat = off_source();
    assert_eq!(system_temperature_k(&flat, &flat, 290.0, 10.0), None);
}

#[test]
fn a_reference_flattens_the_passband_and_keeps_the_line() {
    let reduced = reduce(
        &on_source(),
        &Reduction {
            reference: Some(&off_source()),
            line: LINE,
            order: 1,
        },
    );
    let Some(reduced) = reduced else {
        panic!("no reduction");
    };
    assert!((reduced[256] - 0.05).abs() < 1e-6, "{}", reduced[256]);
    assert!(reduced[20].abs() < 1e-6, "{}", reduced[20]);
}

#[test]
fn a_fitted_baseline_stands_in_for_a_missing_reference() {
    let reduced = reduce(
        &on_source(),
        &Reduction {
            reference: None,
            line: LINE,
            order: 3,
        },
    );
    let Some(reduced) = reduced else {
        panic!("no reduction");
    };
    assert!((reduced[256] - 0.05).abs() < 1e-3, "{}", reduced[256]);
    assert!(reduced[40].abs() < 1e-3, "{}", reduced[40]);
}

#[test]
fn interference_outside_the_line_does_not_bend_the_baseline() {
    let mut on = on_source();
    for level in &mut on[60..64] {
        *level *= 3.0;
    }
    let reduced = reduce(
        &on,
        &Reduction {
            reference: Some(&off_source()),
            line: LINE,
            order: 1,
        },
    );
    let Some(reduced) = reduced else {
        panic!("no reduction");
    };
    assert!((reduced[256] - 0.05).abs() < 1e-4, "{}", reduced[256]);
}

#[test]
fn a_carrier_a_million_times_the_noise_does_not_lift_the_baseline() {
    let mut on = on_source();
    for level in &mut on[60..64] {
        *level *= 1e6;
    }
    for reference in [Some(off_source()), None] {
        let reduced = reduce(
            &on,
            &Reduction {
                reference: reference.as_deref(),
                line: LINE,
                order: 3,
            },
        );
        let Some(reduced) = reduced else {
            panic!("no reduction");
        };
        assert!((reduced[256] - 0.05).abs() < 1e-3, "{}", reduced[256]);
        assert!(reduced[40].abs() < 1e-3, "{}", reduced[40]);
    }
}

#[test]
fn interference_outside_the_window_is_not_counted_as_noise() {
    let mut values = scatter(100);
    let Some(quiet) = line(&values, &(40..43)) else {
        panic!("no line");
    };
    values[10] = 1e6;
    let Some(found) = line(&values, &(40..43)) else {
        panic!("no line");
    };
    assert!((found.noise - quiet.noise).abs() < 2e-4, "{}", found.noise);
}

#[test]
fn a_reference_of_another_size_is_refused() {
    let reduction = Reduction {
        reference: Some(&[1.0; 4]),
        line: LINE,
        order: 1,
    };
    assert_eq!(reduce(&on_source(), &reduction), None);
}

#[test]
fn too_few_bins_fit_no_baseline() {
    assert_eq!(baseline(&[1.0, 2.0, 3.0], &(0..0), 3), None);
    assert_eq!(baseline(&[f64::NAN; 16], &(0..0), 1), None);
}

#[test]
fn a_line_reports_its_peak_area_and_noise() {
    let mut values = scatter(100);
    values[40] = 2.0;
    values[41] = 4.0;
    values[42] = f64::NAN;
    let found = line(&values, &(40..43));
    let Some(found) = found else {
        panic!("no line");
    };
    assert_eq!(found.peak_bin, 41);
    assert_eq!(found.peak, 4.0);
    assert_eq!(found.sum, 6.0);
    assert!(
        (found.noise - SCATTER_SIGMA).abs() < 3e-4,
        "{}",
        found.noise
    );
}

#[test]
fn an_empty_window_holds_no_line() {
    assert_eq!(line(&[1.0, 2.0], &(5..9)), None);
    assert_eq!(line(&[f64::NAN], &(0..1)), None);
}
