use sdrmm_wire::Range;

use crate::convert::ByteCoding;

/// The two windows the RTL2832U resampler holds, in whole hertz. Rates between them alias.
pub const RATE_WINDOWS: [(u32, u32); 2] = [(225_001, 300_000), (900_001, 3_200_000)];

/// The rates offered as a menu, each inside one of [`RATE_WINDOWS`].
pub const RATE_MENU: [f64; 9] = [
    250_000.0,
    1_024_000.0,
    1_536_000.0,
    1_920_000.0,
    2_048_000.0,
    2_400_000.0,
    2_560_000.0,
    2_880_000.0,
    3_200_000.0,
];

/// The R820T and R828D tuner gain steps, in tenths of a dB.
pub const R82XX_GAINS: [i32; 29] = [
    0, 9, 14, 27, 37, 77, 87, 125, 144, 157, 166, 197, 207, 229, 254, 280, 297, 328, 338, 364, 372,
    386, 402, 421, 434, 439, 445, 480, 496,
];

/// The RTL2832U's unsigned 8-bit I/Q, whose zero sits a little below mid-scale.
pub const CODING: ByteCoding = ByteCoding::OffsetBinary {
    offset: 127.4,
    full_scale: 127.5,
};

pub fn rate_ranges() -> Vec<Range> {
    RATE_WINDOWS
        .iter()
        .map(|&(min, max)| Range {
            min: f64::from(min),
            max: f64::from(max),
            step: None,
        })
        .collect()
}

/// The table entry closest to `tenths`, the lower one on a tie.
pub fn nearest_gain(table: &[i32], tenths: i32) -> Option<i32> {
    table
        .iter()
        .copied()
        .min_by_key(|g| ((i64::from(*g) - i64::from(tenths)).abs(), i64::from(*g)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_menu_rate_sits_inside_a_window() {
        let ranges = rate_ranges();
        assert_eq!(ranges.len(), RATE_WINDOWS.len());
        for rate in RATE_MENU {
            assert!(sdrmm_wire::any_range_holds(&ranges, rate), "{rate}");
        }
        for gap in [225_000.0, 500_000.0, 900_000.0, 3_200_001.0] {
            assert!(!sdrmm_wire::any_range_holds(&ranges, gap), "{gap}");
        }
    }

    #[test]
    fn the_r82xx_table_rises_from_zero_to_49_6_db() {
        assert!(R82XX_GAINS.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(R82XX_GAINS.first(), Some(&0));
        assert_eq!(R82XX_GAINS.last(), Some(&496));
    }

    #[test]
    fn nearest_gain_snaps_clamps_and_breaks_ties_downward() {
        let table = [0, 100, 200];
        assert_eq!(nearest_gain(&table, -50), Some(0));
        assert_eq!(nearest_gain(&table, 400), Some(200));
        assert_eq!(nearest_gain(&table, 100), Some(100));
        assert_eq!(nearest_gain(&table, 130), Some(100));
        assert_eq!(nearest_gain(&table, 170), Some(200));
        assert_eq!(nearest_gain(&table, 150), Some(100));
        assert_eq!(nearest_gain(&[], 100), None);
    }

    #[test]
    fn codes_map_across_full_scale() {
        for (code, expected) in [
            (0u8, -0.999_215_7f32),
            (127, -0.003_137_3),
            (128, 0.004_705_9),
            (255, 1.000_784_3),
        ] {
            let got = CODING.level(code);
            assert!(
                (got - expected).abs() < 1e-6,
                "code {code}: {got} != {expected}"
            );
        }
    }

    #[test]
    fn conversion_is_monotonic_and_bounded() {
        let mut previous = f32::NEG_INFINITY;
        for code in 0..=255u8 {
            let value = CODING.level(code);
            assert!(value > previous, "code {code} not monotonic");
            assert!(value.abs() <= 1.001, "code {code} exceeds full scale");
            previous = value;
        }
    }
}
