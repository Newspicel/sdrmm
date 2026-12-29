mod design;
mod kernel;
mod line;
#[cfg(target_arch = "aarch64")]
mod neon;
mod plan;
#[cfg(test)]
mod ragged;
mod run;
#[cfg(any(test, not(any(target_arch = "aarch64", target_arch = "x86_64"))))]
mod scalar;
mod stream;
#[cfg(target_arch = "x86_64")]
mod x86;

pub use design::{
    MIN_TAPS, RemezError, design_bandpass, design_cosine_biphase, design_cosine_shaping,
    design_equiripple, design_gaussian, design_halfband, design_halfband_equiripple,
    design_lowpass, design_lowpass_blackman_harris, design_lowpass_equiripple,
    design_lowpass_kaiser, design_rrc, design_rrc_unit_energy, halfband_taps, kaiser_beta,
    kaiser_taps, kaiser_transition, rrc_pulse,
};
pub(crate) use design::{blackman_taps, reversed_branch};
pub(crate) use kernel::{Accumulate, GROUP_BLOCKS, Isa, Sample, plane_interpolated};
pub(crate) use line::DelayLine;
#[cfg(target_arch = "aarch64")]
pub(crate) use neon::real_to_complex_blocks;
#[cfg(test)]
pub(crate) use ragged::in_ragged_blocks;
pub(crate) use stream::StreamFir;
