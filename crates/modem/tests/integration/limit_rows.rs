use sdrmm_modem_test_support::ber::limits::{self, Criterion, LimitRow};

/// [`axis_row`] searched with its probes side by side, for a row whose probes are slow.
pub fn axis_row_apart(
    axis: &str,
    unit: &str,
    max_axis: f64,
    tolerance: f64,
    ber_at: impl Fn(f64) -> f64 + Sync,
) -> LimitRow {
    let criterion = Criterion::FailureBer;
    LimitRow {
        axis: axis.to_owned(),
        unit: unit.to_owned(),
        threshold: limits::search_axis_limit_apart(criterion, max_axis, tolerance, ber_at),
        criterion: criterion.label(),
    }
}

/// The worst value along one impairment axis the link survives without a failed frame.
pub fn axis_row(
    axis: &str,
    unit: &str,
    max_axis: f64,
    tolerance: f64,
    ber_at: impl Fn(f64) -> f64,
) -> LimitRow {
    limits::measure_axis_row(
        axis,
        unit,
        Criterion::FailureBer,
        max_axis,
        tolerance,
        ber_at,
    )
}

/// [`axis_row`] for a row a seed survey shows moving further than its table's tolerance:
/// `ber_at` takes the seed of each pooled probe.
pub fn robust_axis_row(
    axis: &str,
    unit: &str,
    max_axis: f64,
    tolerance: f64,
    seed: u64,
    ber_at: impl Fn(u64, f64) -> f64,
) -> LimitRow {
    limits::measure_robust_axis_row(
        axis,
        unit,
        Criterion::FailureBer,
        (max_axis, tolerance),
        seed,
        ber_at,
    )
}
