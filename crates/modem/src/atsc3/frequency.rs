//! The ATSC 3.0 frequency interleaver (A/322 7.3): one pseudo-random permutation per symbol
//! from a wire-permuted address generator and a symbol offset that changes every symbol pair.
//!
//! Symbol `l` counts from the first Preamble symbol through the first subframe and restarts
//! at the first symbol of every later subframe, where the generators are reset.

#[cfg(test)]
mod tests;

use std::fmt;

use num_complex::Complex32;

use super::FftSize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InterleaveError {
    /// More cells than the address space `M_max` holds.
    Cells {
        cells: usize,
        max: usize,
    },
    Length {
        expected: usize,
        got: usize,
    },
}

impl fmt::Display for InterleaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cells { cells, max } => write!(f, "{cells} cells exceed the {max} addresses"),
            Self::Length { expected, got } => write!(f, "expected {expected} cells, got {got}"),
        }
    }
}

impl std::error::Error for InterleaveError {}

/// The interleaving sequence generator `R'`: taps and the wire permutations of Tables 7.12 to
/// 7.14, listed from `R'` bit `N_r - 2` down to bit 0.
struct Wiring {
    taps: &'static [u32],
    even: &'static [u32],
    odd: &'static [u32],
    offset_taps: &'static [u32],
}

const WIRING_8K: Wiring = Wiring {
    taps: &[0, 1, 4, 6],
    even: &[5, 11, 3, 0, 10, 8, 6, 9, 2, 4, 1, 7],
    odd: &[8, 10, 7, 6, 0, 5, 2, 1, 3, 9, 4, 11],
    offset_taps: &[0, 1, 4, 5, 9, 11],
};

const WIRING_16K: Wiring = Wiring {
    taps: &[0, 1, 4, 5, 9, 11],
    even: &[8, 4, 3, 2, 0, 11, 1, 5, 12, 10, 6, 7, 9],
    odd: &[7, 9, 5, 3, 11, 1, 4, 0, 2, 12, 10, 8, 6],
    offset_taps: &[0, 1, 2, 12],
};

const WIRING_32K: Wiring = Wiring {
    taps: &[0, 1, 2, 12],
    even: &[6, 5, 0, 10, 8, 1, 11, 12, 2, 9, 4, 3, 13, 7],
    odd: &[6, 5, 0, 10, 8, 1, 11, 12, 2, 9, 4, 3, 13, 7],
    offset_taps: &[0, 1],
};

/// The frequency interleaver of one FFT size. Its address tables are built once; each
/// symbol then costs one pass over `M_max` addresses and no allocation.
#[derive(Clone, Debug)]
pub struct FrequencyInterleaver {
    fft: FftSize,
    /// `(i mod 2) 2^(N_r - 1) + R_i` for even and odd symbols.
    addresses: [Vec<u16>; 2],
    /// `G_k` over one period of the symbol offset generator.
    offsets: Vec<u16>,
}

impl FrequencyInterleaver {
    #[must_use]
    pub fn new(fft: FftSize) -> Self {
        let wiring = match fft {
            FftSize::K8 => &WIRING_8K,
            FftSize::K16 => &WIRING_16K,
            FftSize::K32 => &WIRING_32K,
        };
        let bits = fft.points().trailing_zeros();
        Self {
            fft,
            addresses: [
                addresses(bits, wiring.taps, wiring.even),
                addresses(bits, wiring.taps, wiring.odd),
            ],
            offsets: offsets(bits, wiring.offset_taps),
        }
    }

    #[must_use]
    pub const fn fft(&self) -> FftSize {
        self.fft
    }

    /// The interleaving sequence `H_l(p)` for `p < out.len()`, the cells of symbol `l`.
    pub fn sequence(&self, symbol: usize, out: &mut [u32]) -> Result<(), InterleaveError> {
        self.check(out.len(), out.len())?;
        self.walk(symbol, out.len(), |p, h| out[p] = h as u32);
        Ok(())
    }

    /// Interleaves symbol `l`: frame-order cells in, carrier-order cells out.
    pub fn interleave<T: Copy>(
        &self,
        symbol: usize,
        input: &[T],
        output: &mut [T],
    ) -> Result<(), InterleaveError> {
        self.check(input.len(), output.len())?;
        if self.writes_by_address(symbol) {
            self.walk(symbol, input.len(), |p, h| output[h] = input[p]);
        } else {
            self.walk(symbol, input.len(), |p, h| output[p] = input[h]);
        }
        Ok(())
    }

    /// Undoes [`FrequencyInterleaver::interleave`]: carrier-order cells in, frame order out.
    pub fn deinterleave<T: Copy>(
        &self,
        symbol: usize,
        input: &[T],
        output: &mut [T],
    ) -> Result<(), InterleaveError> {
        self.check(input.len(), output.len())?;
        if self.writes_by_address(symbol) {
            self.walk(symbol, input.len(), |p, h| output[p] = input[h]);
        } else {
            self.walk(symbol, input.len(), |p, h| output[h] = input[p]);
        }
        Ok(())
    }

    /// [`FrequencyInterleaver::deinterleave`] of cells and their channel state in one pass.
    pub fn deinterleave_with_csi(
        &self,
        symbol: usize,
        cells: &[Complex32],
        csi: &[f32],
        cells_out: &mut [Complex32],
        csi_out: &mut [f32],
    ) -> Result<(), InterleaveError> {
        self.check(cells.len(), cells_out.len())?;
        self.check(cells.len(), csi.len())?;
        self.check(cells.len(), csi_out.len())?;
        if self.writes_by_address(symbol) {
            self.walk(symbol, cells.len(), |p, h| {
                cells_out[p] = cells[h];
                csi_out[p] = csi[h];
            });
        } else {
            self.walk(symbol, cells.len(), |p, h| {
                cells_out[h] = cells[p];
                csi_out[h] = csi[p];
            });
        }
        Ok(())
    }

    /// 32K maps `a[H(p)] = x[p]` on the even symbol of a pair; every other symbol maps
    /// `a[p] = x[H(p)]`.
    fn writes_by_address(&self, symbol: usize) -> bool {
        self.fft == FftSize::K32 && symbol.is_multiple_of(2)
    }

    fn check(&self, cells: usize, other: usize) -> Result<(), InterleaveError> {
        let max = self.fft.points();
        if cells > max {
            return Err(InterleaveError::Cells { cells, max });
        }
        if other != cells {
            return Err(InterleaveError::Length {
                expected: cells,
                got: other,
            });
        }
        Ok(())
    }

    /// Calls `f(p, H_l(p))` for every `p < cells`.
    #[inline]
    fn walk(&self, symbol: usize, cells: usize, mut f: impl FnMut(usize, usize)) {
        let parity = if self.fft == FftSize::K32 {
            0
        } else {
            symbol % 2
        };
        let offset = self.offsets[(symbol / 2) % self.offsets.len()];
        let mut p = 0;
        for &address in &self.addresses[parity] {
            let h = usize::from(address ^ offset);
            if h < cells {
                f(p, h);
                p += 1;
            }
        }
    }
}

/// `(i mod 2) 2^(N_r - 1) + R_i` for `i < 2^N_r`, `R_i` the wired `R'_i` (A/322 7.3).
fn addresses(bits: u32, taps: &[u32], wires: &[u32]) -> Vec<u16> {
    let width = bits - 1;
    let mut register: u32 = 0;
    (0..1u32 << bits)
        .map(|i| {
            register = match i {
                0 | 1 => 0,
                2 => 1,
                _ => {
                    let feedback = taps.iter().fold(0, |bit, &tap| bit ^ (register >> tap & 1));
                    register >> 1 | feedback << (width - 1)
                }
            };
            let wired = wires.iter().enumerate().fold(0, |r, (n, &to)| {
                r | (register >> (width - 1 - n as u32) & 1) << to
            });
            ((i % 2) << width | wired) as u16
        })
        .collect()
}

/// The symbol offsets `G_k` from all ones until the generator repeats (A/322 7.3).
fn offsets(bits: u32, taps: &[u32]) -> Vec<u16> {
    let seed = (1u32 << bits) - 1;
    let mut register = seed;
    let mut all = Vec::new();
    loop {
        all.push(register as u16);
        let feedback = taps.iter().fold(0, |bit, &tap| bit ^ (register >> tap & 1));
        register = register >> 1 | feedback << (bits - 1);
        if register == seed || all.len() >= 1 << bits {
            return all;
        }
    }
}
