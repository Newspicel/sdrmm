use std::ops::Range;

const CLIP_ROUNDS: usize = 5;
const CLIP_SIGMA: f64 = 3.0;
/// A median absolute deviation of normal noise, scaled to its standard deviation.
const MAD_TO_SIGMA: f64 = 1.4826;
/// A bin this close to the baseline, as a fraction of it, is never taken for interference.
const CLIP_FLOOR: f64 = 1e-9;
pub const MAX_BASELINE_ORDER: usize = 7;

/// The mean power of a band over many spectrum frames. Frames are averaged as power, never as
/// decibels, so noise settles on its true level as the square root of their count.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Integration {
    sums: Vec<f64>,
    counts: Vec<u32>,
    frames: u64,
}

impl Integration {
    #[must_use]
    pub fn new(bins: usize) -> Self {
        Self {
            sums: vec![0.0; bins],
            counts: vec![0; bins],
            frames: 0,
        }
    }

    #[must_use]
    pub fn bins(&self) -> usize {
        self.sums.len()
    }

    #[must_use]
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// Adds one frame of decibel bins, skipping bins that hold no measurement. Refuses a frame
    /// of another size.
    pub fn add_db(&mut self, db: &[f32]) -> bool {
        if db.len() != self.sums.len() {
            return false;
        }
        for ((sum, count), level) in self.sums.iter_mut().zip(&mut self.counts).zip(db) {
            if level.is_finite() {
                *sum += 10f64.powf(f64::from(*level) / 10.0);
                *count += 1;
            }
        }
        self.frames += 1;
        true
    }

    /// Mean power per bin, not a number where no frame measured the bin.
    #[must_use]
    pub fn mean(&self) -> Vec<f64> {
        self.sums
            .iter()
            .zip(&self.counts)
            .map(|(sum, count)| {
                if *count == 0 {
                    f64::NAN
                } else {
                    sum / f64::from(*count)
                }
            })
            .collect()
    }

    pub fn clear(&mut self) {
        self.sums.fill(0.0);
        self.counts.fill(0);
        self.frames = 0;
    }
}

/// Averages each run of `factor` bins into one, over the bins that hold a measurement.
#[must_use]
pub fn rebin(values: &[f64], factor: usize) -> Vec<f64> {
    values.chunks(factor.max(1)).map(mean_of_finite).collect()
}

fn mean_of_finite(values: &[f64]) -> f64 {
    let (sum, count) = values
        .iter()
        .filter(|value| value.is_finite())
        .fold((0.0, 0_u32), |(sum, count), value| (sum + value, count + 1));
    if count == 0 {
        f64::NAN
    } else {
        sum / f64::from(count)
    }
}

/// The system temperature on the cold load from a hot and a cold spectrum: the Y factor gives
/// the receiver's own noise per bin, and the median keeps a few bad bins from moving it.
#[must_use]
pub fn system_temperature_k(hot: &[f64], cold: &[f64], hot_k: f64, cold_k: f64) -> Option<f64> {
    let mut receiver: Vec<f64> = hot
        .iter()
        .zip(cold)
        .map(|(hot, cold)| hot / cold)
        .filter(|y| y.is_finite() && *y > 1.0)
        .map(|y| (hot_k - y * cold_k) / (y - 1.0))
        .collect();
    let receiver_k = median(&mut receiver)?;
    (receiver_k > 0.0).then_some(receiver_k + cold_k)
}

/// How a spectrum becomes a flat one: what it is divided by and where its line may stand.
#[derive(Clone, Debug, PartialEq)]
pub struct Reduction<'a> {
    /// A spectrum taken off the source, which carries the receiver's passband and nothing else.
    pub reference: Option<&'a [f64]>,
    /// Bins the baseline fit leaves out, since the line would pull it up.
    pub line: Range<usize>,
    pub order: usize,
}

/// The spectrum as its excess over the system's own noise: zero off the line, and a line of
/// one tenth stands a tenth of the system temperature high. `None` when too few bins are left
/// to fit a baseline.
#[must_use]
pub fn reduce(on: &[f64], reduction: &Reduction<'_>) -> Option<Vec<f64>> {
    let ratio: Vec<f64> = match reduction.reference {
        Some(reference) if reference.len() == on.len() => {
            on.iter().zip(reference).map(|(on, off)| on / off).collect()
        }
        Some(_) => return None,
        None => on.to_vec(),
    };
    let fitted = baseline(&ratio, &reduction.line, reduction.order)?;
    Some(
        ratio
            .iter()
            .zip(&fitted)
            .map(|(value, base)| value / base - 1.0)
            .collect(),
    )
}

/// A polynomial through the bins outside `line`, refitted after dropping bins that stand far
/// off it so interference does not bend it.
#[must_use]
pub fn baseline(values: &[f64], line: &Range<usize>, order: usize) -> Option<Vec<f64>> {
    let order = order.min(MAX_BASELINE_ORDER);
    let mut kept: Vec<usize> = (0..values.len())
        .filter(|bin| !line.contains(bin) && values[*bin].is_finite())
        .collect();
    let mut fit = Polynomial::fit(values, &kept, order)?;
    for _ in 0..CLIP_ROUNDS {
        let off = Scatter::of(kept.iter().map(|bin| values[*bin] - fit.at(*bin)))?;
        let before = kept.len();
        kept.retain(|bin| {
            let base = fit.at(*bin);
            off.holds(values[*bin] - base, CLIP_FLOOR * base.abs())
        });
        if kept.len() == before {
            break;
        }
        fit = Polynomial::fit(values, &kept, order)?;
    }
    Some((0..values.len()).map(|bin| fit.at(bin)).collect())
}

/// Where values centre and how far they scatter, from medians, so interference of any strength
/// in fewer than half of them moves neither.
struct Scatter {
    centre: f64,
    sigma: f64,
}

impl Scatter {
    fn of(values: impl Iterator<Item = f64>) -> Option<Self> {
        let mut values: Vec<f64> = values.collect();
        let centre = median(&mut values)?;
        for value in &mut values {
            *value = (*value - centre).abs();
        }
        let sigma = MAD_TO_SIGMA * median(&mut values)?;
        Some(Self { centre, sigma })
    }

    fn holds(&self, value: f64, floor: f64) -> bool {
        (value - self.centre).abs() <= (CLIP_SIGMA * self.sigma).max(floor)
    }
}

/// A least squares fit in Legendre polynomials over the band, which stays well conditioned
/// where plain powers of the bin number would not.
struct Polynomial {
    weights: Vec<f64>,
    bins: usize,
}

impl Polynomial {
    fn fit(values: &[f64], kept: &[usize], order: usize) -> Option<Self> {
        let terms = order + 1;
        if kept.len() <= terms {
            return None;
        }
        let bins = values.len();
        let mut normal = vec![vec![0.0; terms + 1]; terms];
        for bin in kept {
            let basis = legendre(position(*bin, bins), terms);
            for (row, weight) in normal.iter_mut().zip(&basis) {
                for (cell, other) in row.iter_mut().zip(&basis) {
                    *cell += weight * other;
                }
                row[terms] += weight * values[*bin];
            }
        }
        Some(Self {
            weights: solve(normal)?,
            bins,
        })
    }

    fn at(&self, bin: usize) -> f64 {
        legendre(position(bin, self.bins), self.weights.len())
            .iter()
            .zip(&self.weights)
            .map(|(basis, weight)| basis * weight)
            .sum()
    }
}

fn position(bin: usize, bins: usize) -> f64 {
    if bins < 2 {
        0.0
    } else {
        2.0 * bin as f64 / (bins - 1) as f64 - 1.0
    }
}

fn legendre(x: f64, terms: usize) -> Vec<f64> {
    let mut basis = Vec::with_capacity(terms);
    for degree in 0..terms {
        basis.push(match degree {
            0 => 1.0,
            1 => x,
            _ => {
                let n = degree as f64;
                ((2.0 * n - 1.0) * x * basis[degree - 1] - (n - 1.0) * basis[degree - 2]) / n
            }
        });
    }
    basis
}

/// Solves the augmented system by elimination with row pivoting.
fn solve(mut rows: Vec<Vec<f64>>) -> Option<Vec<f64>> {
    let size = rows.len();
    for column in 0..size {
        let pivot = (column..size)
            .max_by(|a, b| rows[*a][column].abs().total_cmp(&rows[*b][column].abs()))?;
        if rows[pivot][column].abs() < f64::EPSILON {
            return None;
        }
        rows.swap(column, pivot);
        let lead = rows[column].clone();
        for row in rows.iter_mut().skip(column + 1) {
            let scale = row[column] / lead[column];
            for (cell, above) in row.iter_mut().zip(&lead).skip(column) {
                *cell -= scale * above;
            }
        }
    }
    let mut solved = vec![0.0; size];
    for row in (0..size).rev() {
        let known: f64 = (row + 1..size).map(|at| rows[row][at] * solved[at]).sum();
        solved[row] = (rows[row][size] - known) / rows[row][row];
    }
    Some(solved)
}

/// What stands in a line window of a flat spectrum.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Line {
    pub peak: f64,
    pub peak_bin: usize,
    /// Sum of the bins in the window; times the bin width it is the line's area.
    pub sum: f64,
    /// Scatter of the bins outside the window, interference left out: the noise the line
    /// stands in.
    pub noise: f64,
}

#[must_use]
pub fn line(values: &[f64], window: &Range<usize>) -> Option<Line> {
    let window = window.start.min(values.len())..window.end.min(values.len());
    let (peak_bin, peak) = values[window.clone()]
        .iter()
        .enumerate()
        .filter(|(_, value)| value.is_finite())
        .max_by(|a, b| a.1.total_cmp(b.1))
        .map(|(at, value)| (window.start + at, *value))?;
    let sum = values[window.clone()]
        .iter()
        .filter(|value| value.is_finite())
        .sum();
    let outside = values
        .iter()
        .enumerate()
        .filter(|(bin, value)| !window.contains(bin) && value.is_finite())
        .map(|(_, value)| *value);
    Some(Line {
        peak,
        peak_bin,
        sum,
        noise: Scatter::of(outside).map_or(0.0, |scatter| scatter.sigma),
    })
}

fn median(values: &mut [f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_unstable_by(f64::total_cmp);
    let middle = values.len() / 2;
    Some(if values.len().is_multiple_of(2) {
        f64::midpoint(values[middle - 1], values[middle])
    } else {
        values[middle]
    })
}

#[cfg(test)]
mod tests;
