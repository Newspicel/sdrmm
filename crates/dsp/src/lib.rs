pub mod array;
pub mod audio;
pub mod coding;
pub mod demod;
pub mod filter;
pub mod hash;
pub mod math;
pub mod measure;
pub mod radar;
pub mod scene;
pub mod tuning;

#[cfg(test)]
mod testutil;

pub use audio::agc::Agc;
pub use audio::compander::Compander;
pub use audio::compressor::Compressor;
pub use audio::limiter::{Limiter, Peak};
pub use audio::noise::{AutoNotch, ClickRemover, NoiseBlanker, SpectralDenoiser};
pub use audio::squelch::Squelch;
pub use coding::bits::{
    Descrambler, DifferentialDecoder, HDLC_FLAG, HdlcDeframer, HdlcFramer, NrziDecoder, Scrambler,
    SoftFrame, SyncDetector, bits_be, field_msb, hamming_distance, manchester_decode, pack_lsb,
    pack_msb, pack_msb_into, pack_msb_slice, reverse_byte, sign_extend, word_msb,
};
pub use coding::fec::{
    BurstCode, CrcParity, ShortBch, TrellisCode,
    block::{CyclicCode, LinearCode, ParityCode},
    bptc::{Bptc128, Bptc196},
    conv::{CONFIDENT, ERASURE, Soft, Viterbi5, soft},
    conv_soft::SoftViterbi,
    conv7::{ConvCode, Depuncturer, StreamViterbiK7, ViterbiK7, depuncture, puncture},
    conv9::{CodeK9, ViterbiK9},
    crc_msb_bits, crc_repair, crc4_msb, crc8_msb, crc8_msb_table, crc8_msb_tabled, crc16_ccitt,
    crc16_genibus, crc16_genibus_ok, crc16_msb, crc16_msb_bits, crc16_reflected, crc16_x25,
    crc24_reflected, crc32_ieee, crc32_mpeg, crc32_mpeg_update, golay23_correct,
    golay23_decode_soft, golay23_encode, golay23_ok, hdlc_fcs_ok, hdlc_repair, lfsr_digest8,
    lfsr_digest8_reflect, lfsr_digest16,
    prbs::{Prbs, PrbsSpec},
    push_crc16_genibus, rs129_parity,
    rs256::{GF256_PRIMITIVE, ReedSolomon},
    syndrome::SyndromeDecoder,
};
pub use coding::interleave::{ConvolutionalInterleaver, FrameDelay, Permutation};
pub use coding::parts::{Parts, PartsId};
pub use coding::pending::{Ended, Held, Pending};
pub use demod::fm::FmDemod;
pub use demod::ofdm::{CyclicPrefix, CyclicPrefixSearch};
pub use demod::pll::{Costas, LockGate, LoopFilter, Pll};
pub use demod::sync::{BitSync, SymbolSync, farrow};
pub use demod::tone::{
    DTMF_COLUMN_HZ, DTMF_ROW_HZ, DtmfDetector, DtmfKey, DtmfPress, DtmfTiming, Envelope, Goertzel,
    KeyingSlicer, KeyingTiming, ToneCorrelator,
};
pub use filter::decim::{Decimator, DualMixDecimator, MixDecimator, RealDecimator};
pub use filter::fast_fir::FastFir;
pub use filter::fir::{
    RemezError, design_bandpass, design_cosine_biphase, design_cosine_shaping, design_equiripple,
    design_gaussian, design_halfband, design_halfband_equiripple, design_lowpass,
    design_lowpass_blackman_harris, design_lowpass_equiripple, design_lowpass_kaiser, design_rrc,
    design_rrc_unit_energy,
};
pub use filter::firc::FirC;
pub use filter::history::SampleHistory;
pub use filter::iir::{
    Biquad, ComplexOnePole, DcBlocker, Deemphasis, Highpass, IqDcBlocker, Preemphasis, Svf,
    SvfShape, deemphasis_gain, one_pole_coeff,
};
pub use filter::interp::{Interpolator, RealInterpolator};
pub use filter::real_resamp::RealResampler;
pub use filter::resamp::{FixedRatio, FracResampler};
pub use filter::sample_fir::SampleFir;
pub use filter::{average::MovingAverage, frac_delay::FracDelay, moving::MovingSum};
pub use hash::{Fnv1a, fnv1a};
pub use math::db::Decibels;
pub use math::fastmath::{fast_arg, fast_atan2, madd, phase_diff_into};
pub use math::window::{blackman_harris, coherent_gain, hann};
pub use measure::emission::{EmissionMeter, MaskMargin};
pub use measure::level::{LEVEL_FLOOR_DB, LevelMeter, power_db};
pub use measure::spectrum::{
    DbWindowSmoother, NoiseFloor, PowerAverage, SpanFloor, SpectrumAnalyzer, adaptive_db_window,
    decimate_signal, quantize_db,
};
pub use tuning::channelizer::{Channelizer, ChannelizerError};
pub use tuning::ddc::{Ddc, DdcError, flat_bandwidth_hz};
pub use tuning::duc::Duc;
pub use tuning::iq_notch::IqNotch;
pub use tuning::nco::Nco;
pub use tuning::realiq::RealToIq;
