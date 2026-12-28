use super::MANTISSA_BITS;

const EXP2_SERIES: [f32; 7] = [
    1.0,
    std::f32::consts::LN_2,
    0.240_226_5,
    0.055_504_11,
    0.009_618_129,
    0.001_333_356,
    0.000_154_035_3,
];
const EXP2_MIN: f32 = -126.0;
const EXP2_MAX: f32 = 127.499_99;
/// Added to a small value it leaves the nearest whole number in the low mantissa bits.
const ROUND_BIAS: f32 = 1.5 * (1u32 << MANTISSA_BITS) as f32;
/// The bias of a single-precision exponent field.
const EXPONENT_BIAS: i32 = 127;
const POWER_OCTAVES_PER_DB: f32 = 0.1 * std::f32::consts::LOG2_10;

#[must_use]
#[inline(always)]
pub fn fast_exp2(x: f32) -> f32 {
    if cfg!(target_arch = "aarch64") {
        exp2_rounding(x)
    } else {
        exp2_branch_free(x)
    }
}

/// Fastest where rounding is one instruction.
#[inline(always)]
fn exp2_rounding(x: f32) -> f32 {
    if x.is_nan() {
        return x;
    }
    if x < EXP2_MIN {
        return 0.0;
    }
    if x > EXP2_MAX {
        return f32::INFINITY;
    }
    let whole = x.round();
    let scale = f32::from_bits(((whole as i32 + EXPONENT_BIAS) as u32) << MANTISSA_BITS);
    exp2_fraction(x - whole) * scale
}

/// Calls no libm `round` and picks its edge cases last, so a loop over it vectorises on
/// baseline x86.
#[inline(always)]
fn exp2_branch_free(x: f32) -> f32 {
    let bounded = x.clamp(EXP2_MIN, EXP2_MAX);
    let biased = bounded + ROUND_BIAS;
    let whole = biased - ROUND_BIAS;
    let scale =
        f32::from_bits(biased.to_bits().wrapping_add(EXPONENT_BIAS as u32) << MANTISSA_BITS);
    let power = exp2_fraction(bounded - whole) * scale;
    let power = if x < EXP2_MIN { 0.0 } else { power };
    if x > EXP2_MAX { f32::INFINITY } else { power }
}

#[inline(always)]
fn exp2_fraction(t: f32) -> f32 {
    let [c0, c1, c2, c3, c4, c5, c6] = EXP2_SERIES;
    c0 + t * (c1 + t * (c2 + t * (c3 + t * (c4 + t * (c5 + t * c6)))))
}

#[must_use]
#[inline(always)]
pub fn fast_db_to_power(db: f32) -> f32 {
    fast_exp2(db * POWER_OCTAVES_PER_DB)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn db_to_power_tracks_powf_across_the_display_range() {
        for exp2 in [exp2_rounding, exp2_branch_free] {
            let worst = (-3_700..=3_800)
                .map(|step| step as f32 * 0.1)
                .map(|db| {
                    let exact = 10f64.powf(f64::from(db) / 10.0);
                    (f64::from(exp2(db * POWER_OCTAVES_PER_DB)) / exact - 1.0).abs()
                })
                .fold(0.0f64, f64::max);
            assert!(worst < 5e-6, "worst relative error {worst}");
        }
    }

    #[test]
    fn exp2_edges_follow_std() {
        for exp2 in [exp2_rounding, exp2_branch_free] {
            assert_eq!(exp2(0.0), 1.0);
            assert_eq!(exp2(10.0), 1024.0);
            assert_eq!(exp2(-1.0), 0.5);
            assert_eq!(exp2(EXP2_MIN), f32::MIN_POSITIVE);
            assert_eq!(exp2(f32::NEG_INFINITY), 0.0);
            assert_eq!(exp2(-500.0), 0.0);
            assert!(exp2(EXP2_MAX).is_finite());
            assert_eq!(exp2(EXP2_MAX.next_up()), f32::INFINITY);
            assert_eq!(exp2(f32::INFINITY), f32::INFINITY);
            assert!(exp2(f32::NAN).is_nan());
        }
        assert_eq!(fast_db_to_power(f32::NEG_INFINITY), 0.0);
    }
}
