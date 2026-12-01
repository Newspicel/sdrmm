use std::{
    fs, io,
    num::NonZero,
    path::Path,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

use num_complex::Complex;

use super::{
    Curve, CurvePoint, MIN_ERRORS_PER_POINT,
    catalog::{SMOKE_POINTS, Tier},
    impair::{Awgn, ChannelSpec, Impairment},
    perf::{require_baseline_write, write_baseline},
    rng::Rng,
};

pub type ModulateFn = Box<dyn Fn(&[bool]) -> Vec<Complex<f32>>>;

pub type DemodulateFn = Box<dyn Fn(&[Complex<f32>]) -> Vec<bool>>;

pub struct Link {
    pub label: String,
    pub bits_per_trial: usize,
    pub modulate: ModulateFn,
    pub demodulate: DemodulateFn,
}

pub fn sweep_ber(
    link: &Link,
    channel_template: &ChannelSpec,
    points_db: &[f64],
    seed: u64,
    min_errors: u64,
    max_trial_bits: u64,
) -> Curve {
    measure_ber(
        link,
        channel_template,
        points_db,
        seed,
        min_errors,
        max_trial_bits,
    )
    .curve
}

/// A swept curve with how its errors clumped. A trial that loses frame sync takes hundreds of
/// bits with it at once, so a point's spread follows its independent error events, not its bits.
pub struct Measured {
    pub curve: Curve,
    /// Errors per independent event at each point: 1 for scattered bit errors, far more when
    /// whole trials fail together.
    pub clumping: Vec<f64>,
}

impl Measured {
    /// A curve whose errors are taken as independent, as its counts alone suggest.
    #[must_use]
    pub fn scattered(curve: Curve) -> Self {
        let clumping = vec![1.0; curve.points.len()];
        Self { curve, clumping }
    }

    /// A curve whose errors arrived in `events` independent events per point, such as the bit
    /// errors of a coded curve, which come a wrong frame at a time.
    #[must_use]
    pub fn clumped(curve: Curve, events: &[u64]) -> Self {
        assert_eq!(
            events.len(),
            curve.points.len(),
            "{}: one event count per point",
            curve.label
        );
        let clumping = curve
            .points
            .iter()
            .zip(events)
            .map(|(point, &events)| (point.errors as f64 / events.max(1) as f64).max(1.0))
            .collect();
        Self { curve, clumping }
    }
}

pub fn measure_ber(
    link: &Link,
    channel_template: &ChannelSpec,
    points_db: &[f64],
    seed: u64,
    min_errors: u64,
    max_trial_bits: u64,
) -> Measured {
    let stop = Stop {
        min_errors,
        max_trial_bits,
    };
    let measured = points_db.iter().enumerate().map(|(index, &ebn0_db)| {
        measure_point(
            link,
            channel_template,
            ebn0_db,
            point_seed(seed, index),
            stop,
        )
    });
    let (points, clumping) = measured.unzip();
    Measured {
        curve: Curve {
            label: curve_label(link, seed),
            points,
        },
        clumping,
    }
}

fn curve_label(link: &Link, seed: u64) -> String {
    format!("{}, uncoded BER, seed {seed:#x}", link.label)
}

/// When a point has been measured long enough.
#[derive(Clone, Copy)]
struct Stop {
    min_errors: u64,
    max_trial_bits: u64,
}

/// One point of a curve and its clumping, from the trials `seed` draws.
fn measure_point(
    link: &Link,
    channel_template: &ChannelSpec,
    ebn0_db: f64,
    seed: u64,
    stop: Stop,
) -> (CurvePoint, f64) {
    let mut rng = Rng::new(seed);
    let channel = channel_template
        .awgn(Awgn::for_ebn0(ebn0_db, link.bits_per_trial as u64))
        .build();
    let mut tally = TrialTally::default();
    while !tally.has_enough(stop.min_errors) && tally.bits < stop.max_trial_bits {
        let payload = random_bits(&mut rng, link.bits_per_trial);
        let mut wave = (link.modulate)(&payload);
        channel.apply(&mut wave, &mut rng);
        let decoded = (link.demodulate)(&wave);
        let wrong = payload
            .iter()
            .enumerate()
            .filter(|&(i, &sent)| decoded.get(i) != Some(&sent))
            .count() as u64;
        tally.add(payload.len() as u64, wrong);
    }
    let point = CurvePoint {
        ebn0_db,
        errors: tally.errors,
        trials: tally.bits,
    };
    (point, tally.clumping())
}

/// The most errors one failed trial counts for toward a point's error target. A trial that loses
/// its frame or its equaliser takes hundreds of bits at once, so errors alone would end a point
/// after a handful of such trials; a point also waits for `min_errors` / this many failed trials,
/// 100 at [`FULL_ERRORS`](super::catalog::FULL_ERRORS).
pub const ERRORS_PER_FAILED_TRIAL: u64 = 20;

#[derive(Default)]
struct TrialTally {
    bits: u64,
    errors: u64,
    trials: u64,
    failed: u64,
    squared_errors: f64,
}

impl TrialTally {
    fn add(&mut self, bits: u64, errors: u64) {
        self.bits += bits;
        self.errors += errors;
        self.trials += 1;
        self.failed += u64::from(errors > 0);
        self.squared_errors += (errors as f64).powi(2);
    }

    fn has_enough(&self, min_errors: u64) -> bool {
        self.errors >= min_errors && self.failed >= min_errors.div_ceil(ERRORS_PER_FAILED_TRIAL)
    }

    /// How many times the count's relative variance, read from its spread across trials,
    /// exceeds the `1 / errors` of independent errors.
    fn clumping(&self) -> f64 {
        if self.errors == 0 || self.trials < 2 {
            return 1.0;
        }
        let errors = self.errors as f64;
        let relative_variance = self.squared_errors / errors.powi(2) - 1.0 / self.trials as f64;
        (relative_variance * errors).max(1.0)
    }
}

pub(crate) fn point_seed(seed: u64, index: usize) -> u64 {
    seed.wrapping_add((index as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15))
}

fn random_bits(rng: &mut Rng, n: usize) -> Vec<bool> {
    let mut bits = Vec::with_capacity(n);
    while bits.len() < n {
        let mut word = rng.next_u64();
        let take = 64.min(n - bits.len());
        for _ in 0..take {
            bits.push(word & 1 == 1);
            word >>= 1;
        }
    }
    bits
}

/// A curve point stops at a fixed trial cap, so its tail carries few errors and its own Poisson
/// spread is wider than any flat tolerance, and errors that clump into failed trials spread
/// wider still. Both counts are drawn from the same physics, so the committed count is taken to
/// clump as the measured one does, and the ratio is allowed the spread the two counts actually
/// support, never less than the flat floor.
const CURVE_SIGMAS: f64 = 5.0;
const CURVE_FLOOR_LOG10: f64 = 0.1;

#[must_use]
pub fn curve_tolerance_log10(measured_errors: u64, committed_errors: u64, clumping: f64) -> f64 {
    let spread = |errors: u64| clumping.max(1.0) / errors.max(1) as f64;
    let sigma = (spread(measured_errors) + spread(committed_errors)).sqrt();
    (1.0 + CURVE_SIGMAS * sigma).log10().max(CURVE_FLOOR_LOG10)
}

/// Every point of `measured` held to the committed point on the same grid as tightly as both
/// error counts and the measured clumping allow; one line per point that is not.
#[must_use]
pub fn curve_faults(name: &str, measured: &Measured, committed: &[CurvePoint]) -> Vec<String> {
    let Measured {
        curve: measured,
        clumping,
    } = measured;
    let same_grid = measured.points.len() == committed.len()
        && measured
            .points
            .iter()
            .zip(committed)
            .all(|(m, c)| (m.ebn0_db - c.ebn0_db).abs() < 1e-9);
    if !same_grid {
        return vec![format!("{name}: grid changed")];
    }
    let mut faults = Vec::new();
    for ((m, c), &clumping) in measured.points.iter().zip(committed).zip(clumping) {
        let ratio = (resolved_rate(m) / resolved_rate(c)).log10().abs();
        let allowed = curve_tolerance_log10(m.errors, c.errors, clumping);
        if ratio >= allowed {
            faults.push(format!(
                "{name} at {} dB: committed BER {:.3e} over {} errors, measured {:.3e} over {} \
                 errors in clumps of {clumping:.1}, {ratio:.3} decades apart against \
                 {allowed:.3} allowed",
                c.ebn0_db,
                c.rate(),
                c.errors,
                m.rate(),
                m.errors,
            ));
        }
    }
    faults
}

/// A point that counted no errors only says its rate is below one error in its trials, so it is
/// held at that bound, as [`curve_tolerance_log10`] counts it, rather than at zero.
fn resolved_rate(point: &CurvePoint) -> f64 {
    point.errors.max(1) as f64 / point.trials.max(1) as f64
}

pub fn assert_curve_matches(name: &str, measured: &Measured, committed: &Curve) {
    let faults = curve_faults(name, measured, &committed.points);
    assert!(faults.is_empty(), "{}", faults.join("\n"));
}

/// One line per point resting on fewer than [`MIN_ERRORS_PER_POINT`] independent error events,
/// its errors over their clumping. A point the trial cap cut short is worth the events it
/// counted: a hundred scattered bit errors are a measured rate, a hundred bits of a few wrong
/// symbols are not.
#[must_use]
pub fn thin_points(name: &str, measured: &Measured) -> Vec<String> {
    measured
        .curve
        .points
        .iter()
        .zip(&measured.clumping)
        .filter_map(|(point, &clumping)| {
            let events = point.errors as f64 / clumping.max(1.0);
            (events < MIN_ERRORS_PER_POINT as f64).then(|| {
                format!(
                    "{name} at {} dB: {} errors in clumps of {clumping:.1} are {events:.0} \
                     independent events, under the floor of {MIN_ERRORS_PER_POINT}",
                    point.ebn0_db, point.errors
                )
            })
        })
        .collect()
}

/// The quick check of a committed curve: the first [`SMOKE_POINTS`] of its full sweep,
/// remeasured and held to the committed points as [`assert_curve_matches`] holds a full one.
pub fn assert_prefix_matches(
    name: &str,
    link: &Link,
    template: &ChannelSpec,
    full: &Tier,
    committed: &Curve,
) {
    let grid = &full.grid[..SMOKE_POINTS.min(full.grid.len())];
    let measured = measure_ber(
        link,
        template,
        grid,
        full.seed,
        full.min_errors,
        full.max_trial_bits,
    );
    let prefix = committed
        .points
        .get(..grid.len())
        .unwrap_or(&committed.points);
    let faults = curve_faults(name, &measured, prefix);
    assert!(faults.is_empty(), "{}", faults.join("\n"));
}

/// One curve's quick check: how its link is made, its full sweep and its committed curve.
pub struct Prefix<'a> {
    pub name: &'a str,
    pub link: fn() -> Link,
    pub full: &'a Tier,
    pub committed: &'a Curve,
}

impl Prefix<'_> {
    fn points(&self) -> usize {
        SMOKE_POINTS.min(self.full.grid.len())
    }

    /// Point `index` of the full sweep, on the plain channel.
    fn measure(&self, index: usize) -> (CurvePoint, f64) {
        let stop = Stop {
            min_errors: self.full.min_errors,
            max_trial_bits: self.full.max_trial_bits,
        };
        measure_point(
            &(self.link)(),
            &ChannelSpec::default(),
            self.full.grid[index],
            point_seed(self.full.seed, index),
            stop,
        )
    }
}

/// [`assert_prefix_matches`] over many curves on the plain channel at once. Every point is
/// measured on a thread with a link of its own and keeps its seed, so the numbers are those
/// of the one-by-one check and only the wait is shorter.
pub fn assert_prefixes_match(curves: &[Prefix<'_>]) {
    let jobs: Vec<(usize, usize)> = curves
        .iter()
        .enumerate()
        .flat_map(|(curve, prefix)| (0..prefix.points()).map(move |point| (curve, point)))
        .collect();
    let next = AtomicUsize::new(0);
    let done: Mutex<Vec<Option<(CurvePoint, f64)>>> =
        Mutex::new(jobs.iter().map(|_| None).collect());
    let workers = thread::available_parallelism().map_or(1, NonZero::get);
    thread::scope(|scope| {
        for _ in 0..workers.min(jobs.len()) {
            scope.spawn(|| {
                loop {
                    let at = next.fetch_add(1, Ordering::Relaxed);
                    let Some(&(curve, point)) = jobs.get(at) else {
                        break;
                    };
                    let measured = curves[curve].measure(point);
                    done.lock().unwrap_or_else(PoisonError::into_inner)[at] = Some(measured);
                }
            });
        }
    });
    let mut measured = done
        .into_inner()
        .unwrap_or_else(PoisonError::into_inner)
        .into_iter();
    let mut faults = Vec::new();
    for prefix in curves {
        let (points, clumping): (Vec<_>, Vec<_>) =
            measured.by_ref().take(prefix.points()).flatten().unzip();
        let remeasured = Measured {
            curve: Curve {
                label: prefix.name.to_owned(),
                points,
            },
            clumping,
        };
        let committed = &prefix.committed.points;
        let committed = committed.get(..prefix.points()).unwrap_or(committed);
        faults.extend(curve_faults(prefix.name, &remeasured, committed));
    }
    assert!(faults.is_empty(), "{}", faults.join("\n"));
}

/// Holds a remeasured curve to the committed one at `path`. A missing baseline is a fault, not a
/// fresh blessing, unless the run asks to write it.
pub fn check_or_write_baseline(name: &str, measured: &Measured, path: &Path) {
    for (p, clumping) in measured.curve.points.iter().zip(&measured.clumping) {
        println!(
            "{:>5.1} dB  {:>8} / {:<10} BER {:.3e}  clumps of {clumping:.1}",
            p.ebn0_db,
            p.errors,
            p.trials,
            p.rate()
        );
    }
    if path.exists() {
        let committed =
            load_json(path).unwrap_or_else(|error| panic!("{name}: {}: {error}", path.display()));
        assert_curve_matches(name, measured, &committed);
    } else {
        require_baseline_write(name);
        write_baseline(path, |path| save_json(&measured.curve, path));
    }
}

pub fn save_json(curve: &Curve, path: &Path) -> io::Result<()> {
    let mut text = serde_json::to_string_pretty(curve).map_err(io::Error::other)?;
    text.push('\n');
    fs::write(path, text)
}

pub fn load_json(path: &Path) -> io::Result<Curve> {
    let text = fs::read_to_string(path)?;
    serde_json::from_str(&text).map_err(io::Error::other)
}

pub fn save_csv(curve: &Curve, path: &Path) -> io::Result<()> {
    let mut text = String::from("ebn0_db,rate,errors,trials\n");
    for p in &curve.points {
        text.push_str(&format!(
            "{},{},{},{}\n",
            p.ebn0_db,
            p.rate(),
            p.errors,
            p.trials
        ));
    }
    fs::write(path, text)
}

pub fn load_csv(path: &Path) -> io::Result<Curve> {
    let text = fs::read_to_string(path)?;
    let mut lines = text.lines();
    let header = lines.next().unwrap_or("");
    if header != "ebn0_db,rate,errors,trials" {
        return Err(io::Error::other(format!(
            "unexpected CSV header {header:?}"
        )));
    }
    let mut points = Vec::new();
    for line in lines.filter(|l| !l.is_empty()) {
        let mut fields = line.split(',');
        let (Some(db), _rate, Some(errors), Some(trials)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return Err(io::Error::other(format!("short CSV row {line:?}")));
        };
        points.push(CurvePoint {
            ebn0_db: db.parse().map_err(io::Error::other)?,
            errors: errors.parse().map_err(io::Error::other)?,
            trials: trials.parse().map_err(io::Error::other)?,
        });
    }
    let label = path
        .file_stem()
        .map_or_default(|s| s.to_string_lossy().into_owned());
    Ok(Curve { label, points })
}

pub fn penalty_db(measured: &Curve, oracle: impl Fn(f64) -> f64, at_ber: f64) -> f64 {
    let Some(db_measured) = db_at_ber(measured, at_ber, false) else {
        return f64::INFINITY;
    };
    let Some(db_oracle) = invert_oracle(&oracle, at_ber) else {
        return f64::INFINITY;
    };
    db_measured - db_oracle
}

pub fn worst_penalty_db(
    measured: &Curve,
    oracle: impl Fn(f64) -> f64,
    db_lo: f64,
    db_hi: f64,
) -> f64 {
    let mut worst = f64::INFINITY;
    let mut any = false;
    for p in &measured.points {
        if p.ebn0_db < db_lo || p.ebn0_db > db_hi || p.errors == 0 {
            continue;
        }
        let Some(db_oracle) = invert_oracle(&oracle, p.rate()) else {
            return f64::INFINITY;
        };
        let pen = p.ebn0_db - db_oracle;
        if !any || pen.abs() > worst.abs() {
            worst = pen;
            any = true;
        }
    }
    worst
}

pub fn penalty_db_vs_curve(measured: &Curve, reference: &Curve, at_ber: f64) -> f64 {
    let Some(db_measured) = db_at_ber(measured, at_ber, false) else {
        return f64::INFINITY;
    };
    let Some(db_reference) = db_at_ber(reference, at_ber, false) else {
        return f64::INFINITY;
    };
    db_measured - db_reference
}

pub fn worst_penalty_db_vs_curve(
    measured: &Curve,
    reference: &Curve,
    db_lo: f64,
    db_hi: f64,
) -> f64 {
    let mut worst = f64::INFINITY;
    let mut any = false;
    for p in &measured.points {
        if p.ebn0_db < db_lo || p.ebn0_db > db_hi || p.errors == 0 {
            continue;
        }
        let Some(db_reference) = db_at_ber_near(reference, p.rate(), p.ebn0_db) else {
            return f64::INFINITY;
        };
        let pen = p.ebn0_db - db_reference;
        if !any || pen.abs() > worst.abs() {
            worst = pen;
            any = true;
        }
    }
    worst
}

fn log_points(curve: &Curve) -> Vec<(f64, f64)> {
    curve
        .points
        .iter()
        .filter(|p| p.trials > 0)
        .map(|p| {
            let rate = if p.errors == 0 {
                0.5 / p.trials as f64
            } else {
                p.rate()
            };
            (p.ebn0_db, rate.log10())
        })
        .collect()
}

fn crossings(pts: &[(f64, f64)], target: f64) -> impl Iterator<Item = f64> + '_ {
    pts.windows(2).filter_map(move |pair| {
        let ((db_a, la), (db_b, lb)) = (pair[0], pair[1]);
        if (la - target) * (lb - target) > 0.0 {
            return None;
        }
        if (la - lb).abs() < 1e-12 {
            return Some(db_a);
        }
        Some(db_a + (la - target) / (la - lb) * (db_b - db_a))
    })
}

/// Where `curve` reaches `ber`, taking the crossing nearest `near_db` when a statistical
/// plateau crosses it more than once, and extrapolating past the ends.
fn db_at_ber_near(curve: &Curve, ber: f64, near_db: f64) -> Option<f64> {
    if ber <= 0.0 || !ber.is_finite() {
        return None;
    }
    crossings(&log_points(curve), ber.log10())
        .min_by(|a, b| (a - near_db).abs().total_cmp(&(b - near_db).abs()))
        .or_else(|| db_at_ber(curve, ber, true))
}

fn db_at_ber(curve: &Curve, ber: f64, extrapolate: bool) -> Option<f64> {
    if ber <= 0.0 || !ber.is_finite() {
        return None;
    }
    let pts = log_points(curve);
    let target = ber.log10();
    if let Some(db) = crossings(&pts, target).next() {
        return Some(db);
    }
    if extrapolate && pts.len() >= 2 {
        let ((db_a, la), (db_b, lb)) = if target > pts[0].1 {
            (pts[0], pts[1])
        } else {
            (pts[pts.len() - 2], pts[pts.len() - 1])
        };
        if (la - lb).abs() < 1e-12 {
            return None;
        }
        return Some(db_a + (la - target) / (la - lb) * (db_b - db_a));
    }
    None
}

fn invert_oracle(oracle: &impl Fn(f64) -> f64, ber: f64) -> Option<f64> {
    let (mut lo, mut hi) = (-30.0f64, 50.0f64);
    if !(oracle(lo) >= ber && oracle(hi) <= ber) {
        return None;
    }
    while hi - lo > 1e-9 {
        let mid = f64::midpoint(lo, hi);
        if oracle(mid) >= ber {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Some(f64::midpoint(lo, hi))
}

#[cfg(test)]
mod tests {
    use num_complex::Complex;

    use super::*;
    use crate::ber::{catalog::FULL_ERRORS, theory};

    fn toy_bpsk() -> Link {
        Link {
            label: "toy BPSK, 1 sample/bit".to_string(),
            bits_per_trial: 2048,
            modulate: Box::new(|bits| {
                bits.iter()
                    .map(|&b| Complex::new(if b { 1.0 } else { -1.0 }, 0.0))
                    .collect()
            }),
            demodulate: Box::new(|wave| wave.iter().map(|s| s.re > 0.0).collect()),
        }
    }

    #[test]
    fn same_seed_gives_a_byte_identical_curve() {
        let link = toy_bpsk();
        let points = [0.0, 2.0, 4.0];
        let spec = ChannelSpec::default();
        let a = sweep_ber(&link, &spec, &points, 0x5eed, 50, 1_000_000);
        let b = sweep_ber(&link, &spec, &points, 0x5eed, 50, 1_000_000);
        assert_eq!(a, b);
        let c = sweep_ber(&link, &spec, &points, 0x5eee, 50, 1_000_000);
        assert_ne!(a, c, "a different seed must give a different realisation");
    }

    #[test]
    fn toy_bpsk_matches_theory() {
        let link = toy_bpsk();
        let points = [0.0, 2.0, 4.0, 6.0];
        let curve = sweep_ber(&link, &ChannelSpec::default(), &points, 1, 5000, 10_000_000);
        let worst = worst_penalty_db(&curve, theory::bpsk_ber, 0.0, 6.0);
        assert!(worst.abs() < 0.2, "worst penalty {worst} dB");
    }

    #[test]
    fn point_stops_at_min_errors_or_trial_cap() {
        let link = toy_bpsk();
        let curve = sweep_ber(&link, &ChannelSpec::default(), &[0.0, 20.0], 7, 100, 50_000);
        let failed_trials = 100u64.div_ceil(ERRORS_PER_FAILED_TRIAL);
        assert!(curve.points[0].errors >= 100);
        assert!(curve.points[0].trials <= failed_trials * link.bits_per_trial as u64);
        assert!(curve.points[1].trials >= 50_000);
        assert!(curve.points[1].trials < 50_000 + link.bits_per_trial as u64);
    }

    const PREFIX_GRID: [f64; 4] = [1.0, 2.0, 3.0, 4.0];

    #[test]
    fn a_prefix_on_its_committed_curve_holds() {
        let link = toy_bpsk();
        let committed = sweep_ber(
            &link,
            &ChannelSpec::default(),
            &PREFIX_GRID,
            0x9e11,
            FULL_ERRORS,
            400_000,
        );
        assert_prefix_matches(
            "toy",
            &link,
            &ChannelSpec::default(),
            &Tier::full(&PREFIX_GRID, 0x9e11, 400_000),
            &committed,
        );
    }

    #[test]
    #[should_panic(expected = "decades apart")]
    fn a_prefix_a_decibel_off_its_committed_curve_is_caught() {
        let link = toy_bpsk();
        let mut committed = sweep_ber(
            &link,
            &ChannelSpec::default(),
            &[0.0, 1.0, 2.0, 3.0, 4.0, 5.0],
            0x9e11,
            FULL_ERRORS,
            400_000,
        );
        for point in &mut committed.points {
            point.ebn0_db += 1.0;
        }
        assert_prefix_matches(
            "toy",
            &link,
            &ChannelSpec::default(),
            &Tier::full(&PREFIX_GRID, 0x9e12, 400_000),
            &committed,
        );
    }

    #[test]
    fn penalty_reads_a_known_shift() {
        let synth = |shift_db: f64| Curve {
            label: format!("synthetic bpsk shifted {shift_db} dB"),
            points: (0..=10)
                .map(|db| {
                    let rate = theory::bpsk_ber(f64::from(db) - shift_db);
                    CurvePoint {
                        ebn0_db: f64::from(db),
                        errors: (rate * 1e12) as u64,
                        trials: 1_000_000_000_000,
                    }
                })
                .collect(),
        };
        let exact = synth(0.0);
        let shifted = synth(0.5);
        let pen_exact = penalty_db(&exact, theory::bpsk_ber, 1e-3);
        let pen_shifted = penalty_db(&shifted, theory::bpsk_ber, 1e-3);
        assert!(pen_exact.abs() < 0.03, "exact-curve penalty {pen_exact}");
        assert!((pen_shifted - pen_exact - 0.5).abs() < 0.02);
        assert!(worst_penalty_db(&exact, theory::bpsk_ber, 0.0, 10.0).abs() < 0.01);
        let worst = worst_penalty_db(&shifted, theory::bpsk_ber, 0.0, 10.0);
        assert!((worst - 0.5).abs() < 0.01, "worst {worst}");
        assert!((penalty_db_vs_curve(&shifted, &exact, 1e-3) - 0.5).abs() < 0.03);
        let worst = worst_penalty_db_vs_curve(&shifted, &exact, 0.0, 10.0);
        assert!((worst - 0.5).abs() < 0.05, "worst vs curve {worst}");
    }

    #[test]
    fn a_plateau_compares_each_point_with_the_crossing_beside_it() {
        let plateau = curve_of(vec![
            point(4.0, 265, 1_000),
            point(5.0, 160, 1_000),
            point(6.0, 187, 1_000),
            point(7.0, 80, 1_000),
        ]);
        let worst = worst_penalty_db_vs_curve(&plateau, &plateau, 4.0, 7.0);
        assert!(worst.abs() < 1e-9, "a curve drifts {worst} dB from itself");
    }

    #[test]
    fn out_of_span_comparisons_are_infinite() {
        let curve = Curve {
            label: "one point".to_string(),
            points: vec![CurvePoint {
                ebn0_db: 4.0,
                errors: 1000,
                trials: 100_000,
            }],
        };
        assert!(penalty_db(&curve, theory::bpsk_ber, 1e-9).is_infinite());
        assert!(worst_penalty_db(&curve, theory::bpsk_ber, 10.0, 20.0).is_infinite());
        let empty = Curve {
            label: "empty".to_string(),
            points: vec![],
        };
        assert!(penalty_db_vs_curve(&curve, &empty, 1e-2).is_infinite());
    }

    #[test]
    fn json_round_trips_and_csv_preserves_counts() {
        let dir = std::env::temp_dir().join(format!("sdrmm-modem-sweep-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let curve = Curve {
            label: "io round trip".to_string(),
            points: vec![
                CurvePoint {
                    ebn0_db: 0.0,
                    errors: 123,
                    trials: 4567,
                },
                CurvePoint {
                    ebn0_db: 2.5,
                    errors: 100,
                    trials: 987_654_321,
                },
            ],
        };
        let json = dir.join("curve.json");
        save_json(&curve, &json).unwrap();
        assert_eq!(load_json(&json).unwrap(), curve);
        let csv = dir.join("curve.csv");
        save_csv(&curve, &csv).unwrap();
        let text = std::fs::read_to_string(&csv).unwrap();
        assert!(text.starts_with("ebn0_db,rate,errors,trials\n"));
        let back = load_csv(&csv).unwrap();
        assert_eq!(back.points, curve.points);
        assert_eq!(back.label, "curve");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    #[should_panic(expected = "SDRMM_WRITE_BASELINES")]
    fn a_missing_curve_is_a_fault_not_a_blessing() {
        let path = std::env::temp_dir()
            .join(format!("sdrmm-modem-sweep-missing-{}", std::process::id()))
            .join("curve.json");
        let measured = Measured::scattered(curve_of(vec![point(4.0, 1_000, 100_000)]));
        check_or_write_baseline("missing", &measured, &path);
    }

    #[test]
    fn a_committed_curve_is_checked_and_left_alone() {
        let dir =
            std::env::temp_dir().join(format!("sdrmm-modem-sweep-held-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("curve.json");
        let committed = curve_of(vec![point(4.0, 1_000, 100_000)]);
        save_json(&committed, &path).unwrap();
        let measured = curve_of(vec![point(4.0, 1_010, 100_000)]);
        check_or_write_baseline("held", &Measured::scattered(measured), &path);
        assert_eq!(load_json(&path).unwrap(), committed);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn point(ebn0_db: f64, errors: u64, trials: u64) -> CurvePoint {
        CurvePoint {
            ebn0_db,
            errors,
            trials,
        }
    }

    fn curve_of(points: Vec<CurvePoint>) -> Curve {
        Curve {
            label: "curve".to_owned(),
            points,
        }
    }

    #[test]
    fn a_well_measured_point_keeps_the_flat_tolerance() {
        assert!((curve_tolerance_log10(2_000, 2_000, 1.0) - CURVE_FLOOR_LOG10).abs() < 1e-12);
        assert!((curve_tolerance_log10(946, 946, 1.0) - CURVE_FLOOR_LOG10).abs() < 1e-12);
    }

    #[test]
    fn a_tail_point_is_allowed_the_spread_its_error_count_supports() {
        let tail = curve_tolerance_log10(73, 73, 1.0);
        assert!(tail > CURVE_FLOOR_LOG10, "{tail}");
        assert!(tail < 0.3, "{tail}");
        assert!(
            curve_tolerance_log10(73, 73, 1.0) > curve_tolerance_log10(287, 287, 1.0),
            "fewer errors have to be allowed more spread"
        );
    }

    #[test]
    fn a_tail_that_only_resampled_its_marginal_decisions_still_matches() {
        let committed = curve_of(vec![point(16.0, 73, 6_008_832)]);
        let measured = curve_of(vec![point(16.0, 95, 6_008_832)]);
        assert_curve_matches(
            "cpm/mfsk4_cpfsk_awgn",
            &Measured::scattered(measured),
            &committed,
        );
    }

    #[test]
    fn a_point_without_errors_is_held_at_one_error_in_its_trials() {
        let committed = curve_of(vec![point(10.0, 0, 96), point(17.0, 2, 2_878_272)]);
        let measured = curve_of(vec![point(10.0, 4, 384), point(17.0, 0, 2_878_272)]);
        let faults = curve_faults(
            "dmr soft ber",
            &Measured::clumped(measured, &[1, 0]),
            &committed.points,
        );
        assert!(faults.is_empty(), "{faults:?}");
    }

    #[test]
    fn a_point_without_errors_still_catches_a_curve_that_moved() {
        let committed = curve_of(vec![point(14.0, 0, 2_000_000)]);
        let moved = curve_of(vec![point(14.0, 400, 2_000_000)]);
        let faults = curve_faults("moved", &Measured::scattered(moved), &committed.points);
        assert_eq!(faults.len(), 1, "{faults:?}");
    }

    #[test]
    fn errors_that_come_a_frame_at_a_time_clump_by_the_frame() {
        let curve = curve_of(vec![point(10.0, 78, 384), point(11.0, 3, 9_600)]);
        let measured = Measured::clumped(curve, &[4, 0]);
        assert!((measured.clumping[0] - 19.5).abs() < 1e-12);
        assert!((measured.clumping[1] - 3.0).abs() < 1e-12);
    }

    #[test]
    fn scattered_errors_do_not_clump() {
        let mut tally = TrialTally::default();
        for errors in [3, 1, 2, 4, 2, 3, 1, 2, 3, 2, 4, 1] {
            tally.add(1_024, errors);
        }
        assert!(tally.clumping() < 1.5, "{}", tally.clumping());
    }

    /// A link that loses one frame in eight whole, every payload bit with it, when the noise on
    /// its first three samples leans the same way, and decodes the rest clean.
    fn lossy_packets() -> Link {
        Link {
            label: "toy packets, one in eight lost".to_string(),
            bits_per_trial: 800,
            modulate: Box::new(|bits| {
                bits.iter()
                    .map(|&b| Complex::new(if b { 1.0 } else { -1.0 }, 0.0))
                    .collect()
            }),
            demodulate: Box::new(|wave| {
                if wave.iter().take(3).all(|s| s.im > 0.0) {
                    return Vec::new();
                }
                wave.iter().map(|s| s.re > 0.0).collect()
            }),
        }
    }

    #[test]
    fn a_point_of_lost_frames_waits_for_enough_of_them() {
        let link = lossy_packets();
        let curve = sweep_ber(
            &link,
            &ChannelSpec::default(),
            &[30.0],
            0x1057,
            FULL_ERRORS,
            1 << 30,
        );
        let lost = curve.points[0].errors / link.bits_per_trial as u64;
        assert!(
            lost >= FULL_ERRORS / ERRORS_PER_FAILED_TRIAL,
            "stopped after {lost} lost frames"
        );
    }

    #[test]
    fn scattered_errors_stop_at_their_count() {
        let mut tally = TrialTally::default();
        for _ in 0..100 {
            tally.add(1_024, 20);
        }
        assert!(tally.has_enough(2_000));
        let mut clumped = TrialTally::default();
        for _ in 0..3 {
            clumped.add(800, 800);
        }
        assert!(
            !clumped.has_enough(2_000),
            "three lost frames are no measured rate"
        );
    }

    #[test]
    fn a_lost_frame_counts_as_one_event() {
        let mut tally = TrialTally::default();
        for errors in [512, 0, 0, 0, 515, 0, 0, 0, 509, 0, 0, 0] {
            tally.add(1_024, errors);
        }
        assert!(tally.clumping() > 300.0, "{}", tally.clumping());
    }

    #[test]
    fn a_curve_that_resampled_its_lost_frames_still_matches() {
        let committed = curve_of(vec![point(8.0, 2_044, 13_312)]);
        let measured = Measured {
            curve: curve_of(vec![point(8.0, 2_051, 19_456)]),
            clumping: vec![250.0],
        };
        assert_curve_matches("cpm/gmsk_bt05_datalike_awgn", &measured, &committed);
    }

    #[test]
    fn a_point_is_thin_by_its_events_not_its_errors() {
        let measured = Measured {
            curve: curve_of(vec![
                point(7.0, 195, 3_018_752),
                point(9.0, 128, 3_000_320),
                point(10.0, 99, 3_000_320),
            ]),
            clumping: vec![4.4, 1.0, 1.0],
        };
        let thin = thin_points("spread", &measured);
        assert_eq!(thin.len(), 2, "{thin:?}");
        assert!(thin[0].contains("at 7 dB") && thin[0].contains("44 independent"));
        assert!(thin[1].contains("at 10 dB"), "{thin:?}");
    }

    #[test]
    #[should_panic(expected = "decades apart")]
    fn a_decoder_that_doubled_its_errors_is_still_caught() {
        let committed = curve_of(vec![point(12.0, 2_001, 1_462_272)]);
        let measured = curve_of(vec![point(12.0, 4_002, 1_462_272)]);
        assert_curve_matches(
            "cpm/mfsk4_cpfsk_awgn",
            &Measured::scattered(measured),
            &committed,
        );
    }

    #[test]
    #[should_panic(expected = "decades apart")]
    fn a_tail_that_moved_further_than_its_counts_allow_is_caught() {
        let committed = curve_of(vec![point(16.0, 73, 6_008_832)]);
        let measured = curve_of(vec![point(16.0, 400, 6_008_832)]);
        assert_curve_matches(
            "cpm/mfsk4_cpfsk_awgn",
            &Measured::scattered(measured),
            &committed,
        );
    }
}
