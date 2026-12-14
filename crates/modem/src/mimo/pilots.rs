use std::f32::consts::TAU;

use num_complex::Complex;

use super::Mat;

/// What each stream multiplies its training symbols by, so a receiver can tell the streams
/// apart: one row a stream, one column a training symbol, every row orthogonal to the rest.
#[must_use]
pub fn cover(streams: usize) -> Mat {
    let mut out = Mat::zeros(streams, streams);
    let n = out.rows();
    for stream in 0..n {
        for symbol in 0..n {
            let step = stream * symbol % n;
            out[(stream, symbol)] = if step == 0 {
                Complex::new(1.0, 0.0)
            } else if 2 * step == n {
                Complex::new(-1.0, 0.0)
            } else {
                Complex::from_polar(1.0, -TAU * step as f32 / n as f32)
            };
        }
    }
    out
}

/// The channel from what each antenna received over the training, one row an antenna and one
/// column a training symbol, each already divided by the training value that was sent.
#[must_use]
pub fn estimate(received: &Mat, streams: usize) -> Mat {
    let cover = cover(streams);
    received
        .mul(&cover.hermitian())
        .scaled(1.0 / cover.rows().max(1) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mimo::MAX_DIM;

    #[test]
    fn every_cover_keeps_its_streams_apart() {
        for streams in 1..=MAX_DIM {
            let cover = cover(streams);
            let gram = cover.mul(&cover.hermitian());
            for a in 0..streams {
                for b in 0..streams {
                    let want = if a == b { streams as f32 } else { 0.0 };
                    assert!((gram[(a, b)] - want).norm() < 1e-5, "{streams} {a} {b}");
                }
            }
        }
        let pair = cover(2);
        assert_eq!(pair[(1, 1)], Complex::new(-1.0, 0.0));
        assert_eq!(pair[(1, 0)], Complex::new(1.0, 0.0));
    }

    #[test]
    fn training_gives_the_channel_back() {
        let channel = Mat::from_rows([
            [Complex::new(0.9, 0.1), Complex::new(-0.3, 0.6)],
            [Complex::new(0.2, -0.7), Complex::new(0.8, 0.4)],
            [Complex::new(-0.5, 0.3), Complex::new(0.1, -0.9)],
        ]);
        let found = estimate(&channel.mul(&cover(2)), 2);
        for row in 0..3 {
            for col in 0..2 {
                assert!((found[(row, col)] - channel[(row, col)]).norm() < 1e-5);
            }
        }
    }
}
