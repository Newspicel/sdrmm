use std::ops::{Index, IndexMut};

use num_complex::Complex;

/// The most antennas or streams a matrix holds on either side.
pub const MAX_DIM: usize = 4;

const ZERO: Complex<f32> = Complex::new(0.0, 0.0);
const ONE: Complex<f32> = Complex::new(1.0, 0.0);
/// A pivot this far below the largest cell is no pivot.
const SINGULAR: f32 = 1e-6;

/// A small complex matrix held on the stack. A channel has its receive antennas down and its
/// streams across.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mat {
    rows: usize,
    cols: usize,
    cells: [[Complex<f32>; MAX_DIM]; MAX_DIM],
}

impl Index<(usize, usize)> for Mat {
    type Output = Complex<f32>;

    fn index(&self, (row, col): (usize, usize)) -> &Self::Output {
        &self.cells[row][col]
    }
}

impl IndexMut<(usize, usize)> for Mat {
    fn index_mut(&mut self, (row, col): (usize, usize)) -> &mut Self::Output {
        &mut self.cells[row][col]
    }
}

impl Mat {
    /// Sides past [`MAX_DIM`] are held to it.
    #[must_use]
    pub fn zeros(rows: usize, cols: usize) -> Self {
        Self {
            rows: rows.min(MAX_DIM),
            cols: cols.min(MAX_DIM),
            cells: [[ZERO; MAX_DIM]; MAX_DIM],
        }
    }

    #[must_use]
    pub fn identity(order: usize) -> Self {
        let mut out = Self::zeros(order, order);
        for i in 0..out.rows {
            out.cells[i][i] = ONE;
        }
        out
    }

    #[must_use]
    pub fn from_rows<const R: usize, const C: usize>(rows: [[Complex<f32>; C]; R]) -> Self {
        let mut out = Self::zeros(R, C);
        for (row, cells) in rows.iter().enumerate().take(out.rows) {
            out.cells[row][..out.cols].copy_from_slice(&cells[..out.cols]);
        }
        out
    }

    #[must_use]
    pub const fn rows(&self) -> usize {
        self.rows
    }

    #[must_use]
    pub const fn cols(&self) -> usize {
        self.cols
    }

    #[must_use]
    pub fn row(&self, row: usize) -> &[Complex<f32>] {
        &self.cells[row][..self.cols]
    }

    /// The conjugate transpose.
    #[must_use]
    pub fn hermitian(&self) -> Self {
        let mut out = Self::zeros(self.cols, self.rows);
        for row in 0..self.rows {
            for col in 0..self.cols {
                out.cells[col][row] = self.cells[row][col].conj();
            }
        }
        out
    }

    /// `self` times `right`, over the columns of `self` that `right` has rows for.
    #[must_use]
    pub fn mul(&self, right: &Self) -> Self {
        let inner = self.cols.min(right.rows);
        let mut out = Self::zeros(self.rows, right.cols);
        for row in 0..self.rows {
            for col in 0..right.cols {
                out.cells[row][col] = (0..inner)
                    .map(|k| self.cells[row][k] * right.cells[k][col])
                    .sum();
            }
        }
        out
    }

    /// The Gram matrix: the conjugate transpose times the matrix.
    #[must_use]
    pub fn gram(&self) -> Self {
        self.hermitian().mul(self)
    }

    #[must_use]
    pub fn scaled(mut self, factor: f32) -> Self {
        for row in &mut self.cells {
            for cell in row {
                *cell *= factor;
            }
        }
        self
    }

    /// Adds `value` down the diagonal.
    #[must_use]
    pub fn loaded(mut self, value: f32) -> Self {
        for i in 0..self.rows.min(self.cols) {
            self.cells[i][i] += value;
        }
        self
    }

    /// The sum of every cell's power.
    #[must_use]
    pub fn power(&self) -> f32 {
        (0..self.rows)
            .flat_map(|row| self.row(row))
            .map(Complex::norm_sqr)
            .sum()
    }

    /// The matrix times `input`, one output for each row.
    pub fn apply(&self, input: &[Complex<f32>], out: &mut [Complex<f32>]) {
        for (row, out) in out.iter_mut().enumerate().take(self.rows) {
            *out = self.row(row).iter().zip(input).map(|(a, b)| a * b).sum();
        }
    }

    /// The inverse of a square matrix, or nothing when it has none worth using.
    #[must_use]
    pub fn inverse(&self) -> Option<Self> {
        if self.rows != self.cols {
            return None;
        }
        let n = self.rows;
        let floor = SINGULAR * self.power().sqrt();
        let mut work = *self;
        let mut out = Self::identity(n);
        for col in 0..n {
            let pivot = (col..n).max_by(|&a, &b| {
                work.cells[a][col]
                    .norm_sqr()
                    .total_cmp(&work.cells[b][col].norm_sqr())
            })?;
            let scale = work.cells[pivot][col];
            if !scale.norm().is_finite() || scale.norm() <= floor {
                return None;
            }
            work.cells.swap(col, pivot);
            out.cells.swap(col, pivot);
            for k in 0..n {
                work.cells[col][k] /= scale;
                out.cells[col][k] /= scale;
            }
            for row in (0..n).filter(|&row| row != col) {
                let factor = work.cells[row][col];
                for k in 0..n {
                    let (a, b) = (work.cells[col][k], out.cells[col][k]);
                    work.cells[row][k] -= factor * a;
                    out.cells[row][k] -= factor * b;
                }
            }
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn channel() -> Mat {
        Mat::from_rows([
            [Complex::new(0.9, 0.1), Complex::new(-0.3, 0.6)],
            [Complex::new(0.2, -0.7), Complex::new(0.8, 0.4)],
            [Complex::new(-0.5, 0.3), Complex::new(0.1, -0.9)],
        ])
    }

    fn close(a: &Mat, b: &Mat) -> bool {
        a.rows() == b.rows()
            && a.cols() == b.cols()
            && (0..a.rows()).all(|r| (0..a.cols()).all(|c| (a[(r, c)] - b[(r, c)]).norm() < 1e-4))
    }

    #[test]
    fn a_matrix_times_its_inverse_is_the_identity() {
        let gram = channel().gram();
        let inverse = gram.inverse().expect("full rank");
        assert!(close(&gram.mul(&inverse), &Mat::identity(2)));
        assert!(close(&inverse.mul(&gram), &Mat::identity(2)));
    }

    #[test]
    fn a_singular_or_oblong_matrix_has_no_inverse() {
        let twin = Mat::from_rows([[ONE, ONE], [ONE, ONE]]);
        assert_eq!(twin.inverse(), None);
        assert_eq!(channel().inverse(), None);
        assert_eq!(Mat::zeros(2, 2).inverse(), None);
    }

    #[test]
    fn the_hermitian_turns_and_conjugates() {
        let turned = channel().hermitian();
        assert_eq!((turned.rows(), turned.cols()), (2, 3));
        assert_eq!(turned[(1, 2)], channel()[(2, 1)].conj());
        let mut out = [ZERO; 3];
        channel().apply(&[ONE, Complex::new(0.0, 1.0)], &mut out);
        assert!((out[0] - Complex::new(0.3, -0.2)).norm() < 1e-6);
    }

    #[test]
    fn sides_past_the_limit_are_held_to_it() {
        let big = Mat::zeros(9, 9);
        assert_eq!((big.rows(), big.cols()), (MAX_DIM, MAX_DIM));
    }
}
