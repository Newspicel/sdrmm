use std::ops::Range;

const LIMIT: i16 = 16_383;
const SHALLOW: f32 = 0.4;

/// The curve ln(1 + e^-x) on a decoder's fixed-point scale: the largest of zero, a line of
/// slope 1/2 from ln 2 and a line of slope 1/8. Adding two log-likelihood ratios through it
/// instead of taking the smaller is worth 2 dB on the rate 1/4 codes, whose checks join
/// three or four bits, and needs the ratios to be true ones.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Correction {
    steep: i16,
    shallow: i16,
}

impl Correction {
    /// `unit` is the fixed-point value of a log-likelihood ratio of one.
    #[must_use]
    pub fn new(unit: f32) -> Self {
        let fixed = |value: f32| (value * unit).round().clamp(0.0, f32::from(LIMIT)) as i16;
        Self {
            steep: fixed(std::f32::consts::LN_2),
            shallow: fixed(SHALLOW),
        }
    }
}

/// The check-node update a [`super::QuasiCyclic`] decoder runs. Every kernel is bit exact
/// with [`Kernel::Scalar`]; the others process 8, 16 or 32 lanes at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kernel {
    Scalar,
    Vector,
    #[cfg(target_arch = "x86_64")]
    Wide,
    #[cfg(target_arch = "x86_64")]
    Wide512,
}

impl Kernel {
    #[must_use]
    pub fn detect() -> Self {
        #[cfg(target_arch = "x86_64")]
        if std::arch::is_x86_feature_detected!("avx512bw")
            && std::arch::is_x86_feature_detected!("avx2")
        {
            return Self::Wide512;
        }
        #[cfg(target_arch = "x86_64")]
        if std::arch::is_x86_feature_detected!("avx2") {
            return Self::Wide;
        }
        Self::Vector
    }

    /// Updates one layer: `gathered` holds each circulant's totals row by row and comes back
    /// as the change to them, `messages` the layer's check messages. Each message is the sum,
    /// through `correction`, of the three weakest other inputs of its check, which is every
    /// other input of a check of up to four. When `first_sweep` is set, `messages` is treated as
    /// all zero without being read.
    pub(super) fn update(
        self,
        stride: usize,
        correction: Correction,
        gathered: &mut [i16],
        messages: &mut [i16],
        first_sweep: bool,
    ) {
        let rows = messages.len() - messages.len() % stride;
        let layer = Layer {
            stride,
            rows,
            correction,
            gathered: gathered[..rows].as_mut_ptr(),
            messages: messages.as_mut_ptr(),
        };
        if first_sweep {
            match self {
                Self::Scalar => unsafe { layer.checks::<i16, true>(0..stride) },
                Self::Vector => layer.vector::<true>(),
                #[cfg(target_arch = "x86_64")]
                Self::Wide => unsafe { layer.wide::<true>() },
                #[cfg(target_arch = "x86_64")]
                Self::Wide512 => unsafe { layer.wide512::<true>() },
            }
        } else {
            match self {
                Self::Scalar => unsafe { layer.checks::<i16, false>(0..stride) },
                Self::Vector => layer.vector::<false>(),
                #[cfg(target_arch = "x86_64")]
                Self::Wide => unsafe { layer.wide::<false>() },
                #[cfg(target_arch = "x86_64")]
                Self::Wide512 => unsafe { layer.wide512::<false>() },
            }
        }
    }
}

/// A run of 16-bit lanes one instruction works on at once.
trait Lanes: Copy {
    const WIDTH: usize;
    fn splat(value: i16) -> Self;
    unsafe fn load(from: *const i16) -> Self;
    unsafe fn store(self, to: *mut i16);
    fn xor(self, other: Self) -> Self;
    fn least(self, other: Self) -> Self;
    fn most(self, other: Self) -> Self;
    fn minus(self, other: Self) -> Self;
    fn plus_saturating(self, other: Self) -> Self;
    fn minus_saturating(self, other: Self) -> Self;
    fn magnitude(self) -> Self;
    fn half(self) -> Self;
    fn eighth(self) -> Self;
    /// All ones in each negative lane, zero in the others.
    fn sign(self) -> Self;
    /// `then` in each lane that equals `other`'s, `otherwise` in the rest.
    fn pick(self, other: Self, then: Self, otherwise: Self) -> Self;
}

impl Lanes for i16 {
    const WIDTH: usize = 1;

    #[inline(always)]
    fn splat(value: i16) -> Self {
        value
    }

    #[inline(always)]
    unsafe fn load(from: *const i16) -> Self {
        unsafe { *from }
    }

    #[inline(always)]
    unsafe fn store(self, to: *mut i16) {
        unsafe { *to = self }
    }

    #[inline(always)]
    fn xor(self, other: Self) -> Self {
        self ^ other
    }

    #[inline(always)]
    fn least(self, other: Self) -> Self {
        self.min(other)
    }

    #[inline(always)]
    fn most(self, other: Self) -> Self {
        self.max(other)
    }

    #[inline(always)]
    fn minus(self, other: Self) -> Self {
        self.wrapping_sub(other)
    }

    #[inline(always)]
    fn plus_saturating(self, other: Self) -> Self {
        self.saturating_add(other)
    }

    #[inline(always)]
    fn minus_saturating(self, other: Self) -> Self {
        self.saturating_sub(other)
    }

    #[inline(always)]
    fn magnitude(self) -> Self {
        self.saturating_abs()
    }

    #[inline(always)]
    fn half(self) -> Self {
        self >> 1
    }

    #[inline(always)]
    fn eighth(self) -> Self {
        self >> 3
    }

    #[inline(always)]
    fn sign(self) -> Self {
        self >> 15
    }

    #[inline(always)]
    fn pick(self, other: Self, then: Self, otherwise: Self) -> Self {
        if self == other { then } else { otherwise }
    }
}

/// Two runs side by side, so their dependency chains overlap in the processor.
impl<V: Lanes> Lanes for [V; 2] {
    const WIDTH: usize = 2 * V::WIDTH;

    #[inline(always)]
    fn splat(value: i16) -> Self {
        [V::splat(value); 2]
    }

    #[inline(always)]
    unsafe fn load(from: *const i16) -> Self {
        unsafe { [V::load(from), V::load(from.add(V::WIDTH))] }
    }

    #[inline(always)]
    unsafe fn store(self, to: *mut i16) {
        unsafe {
            self[0].store(to);
            self[1].store(to.add(V::WIDTH));
        }
    }

    #[inline(always)]
    fn xor(self, other: Self) -> Self {
        [self[0].xor(other[0]), self[1].xor(other[1])]
    }

    #[inline(always)]
    fn least(self, other: Self) -> Self {
        [self[0].least(other[0]), self[1].least(other[1])]
    }

    #[inline(always)]
    fn most(self, other: Self) -> Self {
        [self[0].most(other[0]), self[1].most(other[1])]
    }

    #[inline(always)]
    fn minus(self, other: Self) -> Self {
        [self[0].minus(other[0]), self[1].minus(other[1])]
    }

    #[inline(always)]
    fn plus_saturating(self, other: Self) -> Self {
        [
            self[0].plus_saturating(other[0]),
            self[1].plus_saturating(other[1]),
        ]
    }

    #[inline(always)]
    fn minus_saturating(self, other: Self) -> Self {
        [
            self[0].minus_saturating(other[0]),
            self[1].minus_saturating(other[1]),
        ]
    }

    #[inline(always)]
    fn magnitude(self) -> Self {
        [self[0].magnitude(), self[1].magnitude()]
    }

    #[inline(always)]
    fn half(self) -> Self {
        [self[0].half(), self[1].half()]
    }

    #[inline(always)]
    fn eighth(self) -> Self {
        [self[0].eighth(), self[1].eighth()]
    }

    #[inline(always)]
    fn sign(self) -> Self {
        [self[0].sign(), self[1].sign()]
    }

    #[inline(always)]
    fn pick(self, other: Self, then: Self, otherwise: Self) -> Self {
        [
            self[0].pick(other[0], then[0], otherwise[0]),
            self[1].pick(other[1], then[1], otherwise[1]),
        ]
    }
}

#[cfg(target_arch = "aarch64")]
mod neon {
    use std::arch::aarch64::{
        int16x8_t, vbslq_s16, vceqq_s16, vdupq_n_s16, veorq_s16, vld1q_s16, vmaxq_s16, vminq_s16,
        vqabsq_s16, vqaddq_s16, vqsubq_s16, vshrq_n_s16, vst1q_s16, vsubq_s16,
    };

    use super::Lanes;

    impl Lanes for int16x8_t {
        const WIDTH: usize = 8;

        #[inline(always)]
        fn splat(value: i16) -> Self {
            unsafe { vdupq_n_s16(value) }
        }

        #[inline(always)]
        unsafe fn load(from: *const i16) -> Self {
            unsafe { vld1q_s16(from) }
        }

        #[inline(always)]
        unsafe fn store(self, to: *mut i16) {
            unsafe { vst1q_s16(to, self) }
        }

        #[inline(always)]
        fn xor(self, other: Self) -> Self {
            unsafe { veorq_s16(self, other) }
        }

        #[inline(always)]
        fn least(self, other: Self) -> Self {
            unsafe { vminq_s16(self, other) }
        }

        #[inline(always)]
        fn most(self, other: Self) -> Self {
            unsafe { vmaxq_s16(self, other) }
        }

        #[inline(always)]
        fn minus(self, other: Self) -> Self {
            unsafe { vsubq_s16(self, other) }
        }

        #[inline(always)]
        fn plus_saturating(self, other: Self) -> Self {
            unsafe { vqaddq_s16(self, other) }
        }

        #[inline(always)]
        fn minus_saturating(self, other: Self) -> Self {
            unsafe { vqsubq_s16(self, other) }
        }

        #[inline(always)]
        fn magnitude(self) -> Self {
            unsafe { vqabsq_s16(self) }
        }

        #[inline(always)]
        fn half(self) -> Self {
            unsafe { vshrq_n_s16::<1>(self) }
        }

        #[inline(always)]
        fn eighth(self) -> Self {
            unsafe { vshrq_n_s16::<3>(self) }
        }

        #[inline(always)]
        fn sign(self) -> Self {
            unsafe { vshrq_n_s16::<15>(self) }
        }

        #[inline(always)]
        fn pick(self, other: Self, then: Self, otherwise: Self) -> Self {
            unsafe { vbslq_s16(vceqq_s16(self, other), then, otherwise) }
        }
    }
}

#[cfg(target_arch = "x86_64")]
mod x86 {
    use std::arch::x86_64::{
        __m128i, __m256i, __m512i, _mm_adds_epi16, _mm_and_si128, _mm_andnot_si128,
        _mm_cmpeq_epi16, _mm_loadu_si128, _mm_max_epi16, _mm_min_epi16, _mm_or_si128,
        _mm_set1_epi16, _mm_setzero_si128, _mm_srai_epi16, _mm_storeu_si128, _mm_sub_epi16,
        _mm_subs_epi16, _mm_xor_si128, _mm256_adds_epi16, _mm256_blendv_epi8, _mm256_cmpeq_epi16,
        _mm256_loadu_si256, _mm256_max_epi16, _mm256_min_epi16, _mm256_set1_epi16,
        _mm256_setzero_si256, _mm256_srai_epi16, _mm256_storeu_si256, _mm256_sub_epi16,
        _mm256_subs_epi16, _mm256_xor_si256, _mm512_adds_epi16, _mm512_cmpeq_epi16_mask,
        _mm512_loadu_si512, _mm512_mask_blend_epi16, _mm512_max_epi16, _mm512_min_epi16,
        _mm512_set1_epi16, _mm512_setzero_si512, _mm512_srai_epi16, _mm512_storeu_si512,
        _mm512_sub_epi16, _mm512_subs_epi16, _mm512_xor_si512,
    };

    use super::Lanes;

    impl Lanes for __m128i {
        const WIDTH: usize = 8;

        #[inline(always)]
        fn splat(value: i16) -> Self {
            unsafe { _mm_set1_epi16(value) }
        }

        #[inline(always)]
        unsafe fn load(from: *const i16) -> Self {
            unsafe { _mm_loadu_si128(from.cast()) }
        }

        #[inline(always)]
        unsafe fn store(self, to: *mut i16) {
            unsafe { _mm_storeu_si128(to.cast(), self) }
        }

        #[inline(always)]
        fn xor(self, other: Self) -> Self {
            unsafe { _mm_xor_si128(self, other) }
        }

        #[inline(always)]
        fn least(self, other: Self) -> Self {
            unsafe { _mm_min_epi16(self, other) }
        }

        #[inline(always)]
        fn most(self, other: Self) -> Self {
            unsafe { _mm_max_epi16(self, other) }
        }

        #[inline(always)]
        fn minus(self, other: Self) -> Self {
            unsafe { _mm_sub_epi16(self, other) }
        }

        #[inline(always)]
        fn plus_saturating(self, other: Self) -> Self {
            unsafe { _mm_adds_epi16(self, other) }
        }

        #[inline(always)]
        fn minus_saturating(self, other: Self) -> Self {
            unsafe { _mm_subs_epi16(self, other) }
        }

        #[inline(always)]
        fn magnitude(self) -> Self {
            unsafe { _mm_max_epi16(self, _mm_subs_epi16(_mm_setzero_si128(), self)) }
        }

        #[inline(always)]
        fn half(self) -> Self {
            unsafe { _mm_srai_epi16::<1>(self) }
        }

        #[inline(always)]
        fn eighth(self) -> Self {
            unsafe { _mm_srai_epi16::<3>(self) }
        }

        #[inline(always)]
        fn sign(self) -> Self {
            unsafe { _mm_srai_epi16::<15>(self) }
        }

        #[inline(always)]
        fn pick(self, other: Self, then: Self, otherwise: Self) -> Self {
            unsafe {
                let equal = _mm_cmpeq_epi16(self, other);
                _mm_or_si128(
                    _mm_and_si128(equal, then),
                    _mm_andnot_si128(equal, otherwise),
                )
            }
        }
    }

    /// Only reached through [`super::Layer::wide`], which AVX2 gates.
    impl Lanes for __m256i {
        const WIDTH: usize = 16;

        #[inline(always)]
        fn splat(value: i16) -> Self {
            unsafe { _mm256_set1_epi16(value) }
        }

        #[inline(always)]
        unsafe fn load(from: *const i16) -> Self {
            unsafe { _mm256_loadu_si256(from.cast()) }
        }

        #[inline(always)]
        unsafe fn store(self, to: *mut i16) {
            unsafe { _mm256_storeu_si256(to.cast(), self) }
        }

        #[inline(always)]
        fn xor(self, other: Self) -> Self {
            unsafe { _mm256_xor_si256(self, other) }
        }

        #[inline(always)]
        fn least(self, other: Self) -> Self {
            unsafe { _mm256_min_epi16(self, other) }
        }

        #[inline(always)]
        fn most(self, other: Self) -> Self {
            unsafe { _mm256_max_epi16(self, other) }
        }

        #[inline(always)]
        fn minus(self, other: Self) -> Self {
            unsafe { _mm256_sub_epi16(self, other) }
        }

        #[inline(always)]
        fn plus_saturating(self, other: Self) -> Self {
            unsafe { _mm256_adds_epi16(self, other) }
        }

        #[inline(always)]
        fn minus_saturating(self, other: Self) -> Self {
            unsafe { _mm256_subs_epi16(self, other) }
        }

        #[inline(always)]
        fn magnitude(self) -> Self {
            unsafe { _mm256_max_epi16(self, _mm256_subs_epi16(_mm256_setzero_si256(), self)) }
        }

        #[inline(always)]
        fn half(self) -> Self {
            unsafe { _mm256_srai_epi16::<1>(self) }
        }

        #[inline(always)]
        fn eighth(self) -> Self {
            unsafe { _mm256_srai_epi16::<3>(self) }
        }

        #[inline(always)]
        fn sign(self) -> Self {
            unsafe { _mm256_srai_epi16::<15>(self) }
        }

        #[inline(always)]
        fn pick(self, other: Self, then: Self, otherwise: Self) -> Self {
            unsafe { _mm256_blendv_epi8(otherwise, then, _mm256_cmpeq_epi16(self, other)) }
        }
    }

    /// Only reached through [`super::Layer::wide512`], which AVX-512BW gates.
    impl Lanes for __m512i {
        const WIDTH: usize = 32;

        #[inline(always)]
        fn splat(value: i16) -> Self {
            unsafe { _mm512_set1_epi16(value) }
        }

        #[inline(always)]
        unsafe fn load(from: *const i16) -> Self {
            unsafe { _mm512_loadu_si512(from.cast()) }
        }

        #[inline(always)]
        unsafe fn store(self, to: *mut i16) {
            unsafe { _mm512_storeu_si512(to.cast(), self) }
        }

        #[inline(always)]
        fn xor(self, other: Self) -> Self {
            unsafe { _mm512_xor_si512(self, other) }
        }

        #[inline(always)]
        fn least(self, other: Self) -> Self {
            unsafe { _mm512_min_epi16(self, other) }
        }

        #[inline(always)]
        fn most(self, other: Self) -> Self {
            unsafe { _mm512_max_epi16(self, other) }
        }

        #[inline(always)]
        fn minus(self, other: Self) -> Self {
            unsafe { _mm512_sub_epi16(self, other) }
        }

        #[inline(always)]
        fn plus_saturating(self, other: Self) -> Self {
            unsafe { _mm512_adds_epi16(self, other) }
        }

        #[inline(always)]
        fn minus_saturating(self, other: Self) -> Self {
            unsafe { _mm512_subs_epi16(self, other) }
        }

        #[inline(always)]
        fn magnitude(self) -> Self {
            unsafe { _mm512_max_epi16(self, _mm512_subs_epi16(_mm512_setzero_si512(), self)) }
        }

        #[inline(always)]
        fn half(self) -> Self {
            unsafe { _mm512_srai_epi16::<1>(self) }
        }

        #[inline(always)]
        fn eighth(self) -> Self {
            unsafe { _mm512_srai_epi16::<3>(self) }
        }

        #[inline(always)]
        fn sign(self) -> Self {
            unsafe { _mm512_srai_epi16::<15>(self) }
        }

        #[inline(always)]
        fn pick(self, other: Self, then: Self, otherwise: Self) -> Self {
            unsafe {
                _mm512_mask_blend_epi16(_mm512_cmpeq_epi16_mask(self, other), otherwise, then)
            }
        }
    }
}

/// The curve of a [`Correction`], splat across lanes.
#[derive(Clone, Copy)]
struct Curve<V> {
    steep: V,
    shallow: V,
    zero: V,
    limit: V,
}

impl<V: Lanes> Curve<V> {
    #[inline(always)]
    fn new(correction: Correction) -> Self {
        Self {
            steep: V::splat(correction.steep),
            shallow: V::splat(correction.shallow),
            zero: V::splat(0),
            limit: V::splat(LIMIT),
        }
    }

    #[inline(always)]
    fn at(self, distance: V) -> V {
        self.steep
            .minus(distance.half())
            .most(self.shallow.minus(distance.eighth()))
            .most(self.zero)
    }

    /// The magnitude two inputs leave together, `weaker` being no larger than `stronger`.
    #[inline(always)]
    fn join(self, weaker: V, stronger: V) -> V {
        let apart = self.at(stronger.minus(weaker));
        let together = self.at(weaker.plus_saturating(stronger));
        weaker.minus(apart.minus(together)).most(self.zero)
    }
}

#[derive(Clone, Copy)]
struct Layer {
    stride: usize,
    rows: usize,
    correction: Correction,
    gathered: *mut i16,
    messages: *mut i16,
}

const MAX_CACHED_DEGREE: usize = 32;

impl Layer {
    /// Updates the checks of `lanes` a whole `V` at a time. Lanes past the last whole `V` are
    /// left alone.
    #[inline(always)]
    unsafe fn checks<V: Lanes, const FIRST: bool>(self, lanes: Range<usize>) {
        let degree = self.rows.checked_div(self.stride).unwrap_or(0);
        if degree == 0 {
            return;
        }
        let curve = Curve::<V>::new(self.correction);
        let max_v = V::splat(i16::MAX);
        let mut lane = lanes.start;
        if degree <= MAX_CACHED_DEGREE {
            let mut vals = [curve.zero; MAX_CACHED_DEGREE];
            let mut mags = [curve.zero; MAX_CACHED_DEGREE];
            let mut prevs = [curve.zero; MAX_CACHED_DEGREE];
            while lane + V::WIDTH <= lanes.end {
                let mut at = lane;
                let value0 = if FIRST {
                    unsafe { V::load(self.gathered.add(at)) }
                } else {
                    let prev = unsafe { V::load(self.messages.add(at)) };
                    prevs[0] = prev;
                    unsafe { V::load(self.gathered.add(at)) }.minus_saturating(prev)
                };
                let mag0 = value0.magnitude();
                vals[0] = value0;
                mags[0] = mag0;
                let mut sign = value0;
                let mut first = mag0;
                let mut second = max_v;
                let mut third = max_v;
                if degree > 1 {
                    at += self.stride;
                    let value1 = if FIRST {
                        unsafe { V::load(self.gathered.add(at)) }
                    } else {
                        let prev = unsafe { V::load(self.messages.add(at)) };
                        prevs[1] = prev;
                        unsafe { V::load(self.gathered.add(at)) }.minus_saturating(prev)
                    };
                    let mag1 = value1.magnitude();
                    vals[1] = value1;
                    mags[1] = mag1;
                    sign = sign.xor(value1);
                    second = first.most(mag1);
                    first = first.least(mag1);
                    for d in 2..degree {
                        at += self.stride;
                        let value = if FIRST {
                            unsafe { V::load(self.gathered.add(at)) }
                        } else {
                            let prev = unsafe { V::load(self.messages.add(at)) };
                            prevs[d] = prev;
                            unsafe { V::load(self.gathered.add(at)) }.minus_saturating(prev)
                        };
                        let magnitude = value.magnitude();
                        vals[d] = value;
                        mags[d] = magnitude;
                        sign = sign.xor(value);
                        let above_first = first.most(magnitude);
                        first = first.least(magnitude);
                        let above_second = second.most(above_first);
                        second = second.least(above_first);
                        third = third.least(above_second);
                    }
                }
                let pair = curve.join(first, second);
                let without_first = curve.join(second, third).least(curve.limit);
                let without_second = curve.join(first, third).least(curve.limit);
                let without_third = pair.least(curve.limit);
                let all = curve.join(pair, third).least(curve.limit);
                let mut at = lane;
                for d in 0..degree {
                    let value = vals[d];
                    let magnitude = mags[d];
                    let chosen = magnitude.pick(
                        first,
                        without_first,
                        magnitude.pick(
                            second,
                            without_second,
                            magnitude.pick(third, without_third, all),
                        ),
                    );
                    let flip = sign.xor(value).sign();
                    let message = chosen.xor(flip).minus(flip);
                    unsafe {
                        let delta = if FIRST {
                            message
                        } else {
                            message.minus_saturating(prevs[d])
                        };
                        delta.store(self.gathered.add(at));
                        message.store(self.messages.add(at));
                    }
                    at += self.stride;
                }
                lane += V::WIDTH;
            }
            return;
        }
        while lane + V::WIDTH <= lanes.end {
            let mut first = max_v;
            let mut second = max_v;
            let mut third = max_v;
            let mut sign = curve.zero;
            for at in (lane..self.rows).step_by(self.stride) {
                let value = if FIRST {
                    unsafe { V::load(self.gathered.add(at)) }
                } else {
                    unsafe { V::load(self.gathered.add(at)) }
                        .minus_saturating(unsafe { V::load(self.messages.add(at)) })
                };
                sign = sign.xor(value);
                let magnitude = value.magnitude();
                let above_first = first.most(magnitude);
                first = first.least(magnitude);
                let above_second = second.most(above_first);
                second = second.least(above_first);
                third = third.least(above_second);
            }
            let pair = curve.join(first, second);
            let without_first = curve.join(second, third).least(curve.limit);
            let without_second = curve.join(first, third).least(curve.limit);
            let without_third = pair.least(curve.limit);
            let all = curve.join(pair, third).least(curve.limit);
            for at in (lane..self.rows).step_by(self.stride) {
                let (previous, value) = if FIRST {
                    (curve.zero, unsafe { V::load(self.gathered.add(at)) })
                } else {
                    let prev = unsafe { V::load(self.messages.add(at)) };
                    (
                        prev,
                        unsafe { V::load(self.gathered.add(at)) }.minus_saturating(prev),
                    )
                };
                let magnitude = value.magnitude();
                let chosen = magnitude.pick(
                    first,
                    without_first,
                    magnitude.pick(
                        second,
                        without_second,
                        magnitude.pick(third, without_third, all),
                    ),
                );
                let flip = sign.xor(value).sign();
                let message = chosen.xor(flip).minus(flip);
                unsafe {
                    let delta = if FIRST {
                        message
                    } else {
                        message.minus_saturating(previous)
                    };
                    delta.store(self.gathered.add(at));
                    message.store(self.messages.add(at));
                }
            }
            lane += V::WIDTH;
        }
    }

    /// Lanes `from..self.stride` split where the last whole run of `width` ends.
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    fn split(self, from: usize, width: usize) -> (Range<usize>, Range<usize>) {
        let whole = self.stride - (self.stride - from) % width;
        (from..whole, whole..self.stride)
    }

    #[cfg(target_arch = "aarch64")]
    fn vector<const FIRST: bool>(self) {
        use std::arch::aarch64::int16x8_t;
        let (pairs, rest) = self.split(0, 16);
        let (single, loose) = self.split(rest.start, 8);
        unsafe {
            self.checks::<[int16x8_t; 2], FIRST>(pairs);
            self.checks::<int16x8_t, FIRST>(single);
            self.checks::<i16, FIRST>(loose);
        }
    }

    #[cfg(target_arch = "x86_64")]
    fn vector<const FIRST: bool>(self) {
        use std::arch::x86_64::__m128i;
        let (whole, loose) = self.split(0, 8);
        unsafe {
            self.checks::<__m128i, FIRST>(whole);
            self.checks::<i16, FIRST>(loose);
        }
    }

    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    fn vector<const FIRST: bool>(self) {
        unsafe { self.checks::<i16, FIRST>(0..self.stride) };
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    unsafe fn wide<const FIRST: bool>(self) {
        use std::arch::x86_64::__m256i;
        let (pairs, rest) = self.split(0, 32);
        let (single, loose) = self.split(rest.start, 16);
        unsafe {
            self.checks::<[__m256i; 2], FIRST>(pairs);
            self.checks::<__m256i, FIRST>(single);
            self.checks::<i16, FIRST>(loose);
        }
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx512bw,avx2")]
    unsafe fn wide512<const FIRST: bool>(self) {
        use std::arch::x86_64::{__m256i, __m512i};
        let (whole, rest) = self.split(0, 32);
        let (half, loose) = self.split(rest.start, 16);
        unsafe {
            self.checks::<__m512i, FIRST>(whole);
            self.checks::<__m256i, FIRST>(half);
            self.checks::<i16, FIRST>(loose);
        }
    }
}
