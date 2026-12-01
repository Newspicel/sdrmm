//! Helpers decoder tests share: settings, signal shaping, channel runs and view checks.
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "test helpers fail loudly on what a test did not set up"
)]

use std::f64::consts::TAU;

pub mod allocations;
pub mod frames;
/// The known-key voice samples of github.com/tylerwatt12/known-key-mbe-samples: encrypted vocoder
/// frames, their key and the audio they decode to. The ignored tests read a checkout named by
/// `KNOWN_KEY_SAMPLES` and skip without one.
pub mod known_keys;
pub mod scene;
mod tallied;
mod viewer;
pub mod xng;

pub use tallied::Tallied;
pub use viewer::Viewer;

use num_complex::Complex;
use sdrmm_wire::{ChannelParams, ChannelSettings, DecoderEvent};

use sdrmm_decoder::{AUDIO_RATE, Channel, ChannelOutputs, NativeChannel, Retune};
pub use sdrmm_modem_test_support::audio::{dominant_tone, tone_amplitude, tone_power};
use sdrmm_modem_test_support::ber::{
    impair::{Awgn, Cfo, ClockError, DopplerPaths, Impairment, Path},
    rng::Rng,
};

/// Retunes `channel` as the host does: it hands out what the move cuts short into `out`, then
/// a fresh channel from `reopen` takes over unless its decoder keeps its state over a retune.
pub fn retune<C: NativeChannel>(
    channel: &mut C,
    out: &mut ChannelOutputs,
    reopen: impl FnOnce() -> C,
) {
    channel.retuned(out);
    if sdrmm_decoder::retune_of(&C::descriptor().type_id) == Retune::Fresh {
        *channel = reopen();
    }
}

pub fn settings(params: ChannelParams) -> ChannelSettings {
    ChannelSettings {
        frequency_hz: 0.0,
        squelch: sdrmm_wire::Squelch::Off,
        params,
        blanker: Default::default(),
        if_filter: Default::default(),
    }
}

pub fn cf32_le(bytes: &[u8]) -> Vec<Complex<f32>> {
    bytes
        .as_chunks::<8>()
        .0
        .iter()
        .map(|s| {
            Complex::new(
                f32::from_le_bytes([s[0], s[1], s[2], s[3]]),
                f32::from_le_bytes([s[4], s[5], s[6], s[7]]),
            )
        })
        .collect()
}

pub fn complex_tone(freq_norm: f64, len: usize) -> Vec<Complex<f32>> {
    (0..len)
        .map(|n| {
            let p = TAU * freq_norm * n as f64;
            Complex::new(p.cos() as f32, p.sin() as f32)
        })
        .collect()
}

pub fn fm_iq(rate: f64, f_mod: f64, deviation_hz: f64, len: usize) -> Vec<Complex<f32>> {
    let mut phase = 0.0f64;
    (0..len)
        .map(|k| {
            phase += TAU * deviation_hz * (TAU * f_mod * k as f64 / rate).cos() / rate;
            Complex::from_polar(1.0, phase as f32)
        })
        .collect()
}

pub fn am_iq(rate: f64, f_mod: f64, depth: f32, len: usize) -> Vec<Complex<f32>> {
    (0..len)
        .map(|k| {
            let audio = (TAU * f_mod * k as f64 / rate).cos() as f32;
            Complex::new(1.0 + depth * audio, 0.0)
        })
        .collect()
}

pub fn component(iq: &[Complex<f32>], freq_hz: f64, rate: f64) -> f64 {
    let step = TAU * freq_hz / rate;
    let sum: Complex<f64> = iq
        .iter()
        .enumerate()
        .map(|(k, s)| {
            Complex::new(f64::from(s.re), f64::from(s.im))
                * Complex::from_polar(1.0, -step * k as f64)
        })
        .sum();
    sum.norm() / iq.len() as f64
}

/// Chunk lengths that land a block boundary everywhere a decoder keeps state.
const RAGGED_CHUNKS: [usize; 7] = [997, 1, 4_096, 65, 2_048, 7, 1_024];

/// The audio and events of `iq` fed in ragged chunks.
pub fn run_chunked(chan: &mut dyn Channel, iq: &[Complex<f32>]) -> (Vec<f32>, Vec<DecoderEvent>) {
    run_in_chunks(chan, iq, &RAGGED_CHUNKS)
}

pub fn run_in_chunks(
    chan: &mut dyn Channel,
    iq: &[Complex<f32>],
    chunks: &[usize],
) -> (Vec<f32>, Vec<DecoderEvent>) {
    let mut out = ChannelOutputs::default();
    let mut audio = Vec::new();
    let mut events = Vec::new();
    let mut pos = 0;
    for len in chunks.iter().cycle() {
        if pos >= iq.len() {
            break;
        }
        let end = (pos + len).min(iq.len());
        out.reset();
        chan.process(&iq[pos..end], &mut out);
        if !out.audio_pcm.is_empty() {
            assert_eq!(out.audio_rate, AUDIO_RATE);
        }
        audio.extend_from_slice(&out.audio_pcm);
        events.append(&mut out.events);
        pos = end;
    }
    (audio, events)
}

pub fn run_ragged(chan: &mut dyn Channel, iq: &[Complex<f32>]) -> Vec<f32> {
    run_chunked(chan, iq).0
}

pub fn run_events(chan: &mut dyn Channel, iq: &[Complex<f32>]) -> Vec<DecoderEvent> {
    run_chunked(chan, iq).1
}

pub fn split_stereo(pcm: &[f32]) -> (Vec<f32>, Vec<f32>) {
    assert_eq!(pcm.len() % 2, 0, "interleaved stereo needs whole frames");
    (
        pcm.iter().step_by(2).copied().collect(),
        pcm.iter().skip(1).step_by(2).copied().collect(),
    )
}

pub use sdrmm_modem_test_support::noise::complex_noise;

/// `iq` through `impairment`, from a fresh calibrated generator seeded with `seed`.
fn impaired(iq: &[Complex<f32>], impairment: &impl Impairment, seed: u64) -> Vec<Complex<f32>> {
    let mut out = iq.to_vec();
    impairment.apply(&mut out, &mut Rng::new(seed));
    out
}

pub fn frequency_shift(iq: &[Complex<f32>], hz: f64, rate: f64) -> Vec<Complex<f32>> {
    impaired(iq, &Cfo::from_hz(hz, rate), 0)
}

pub fn sample_clock_offset(iq: &[Complex<f32>], ppm: f64) -> Vec<Complex<f32>> {
    impaired(iq, &ClockError::new(ppm), 0)
}

/// `iq` over `paths` of `(delay in samples, gain, Doppler in Hz)`, summed at unit power.
pub fn multipath(iq: &[Complex<f32>], paths: &[(usize, f32, f64)], rate: f64) -> Vec<Complex<f32>> {
    let paths = paths
        .iter()
        .map(|&(delay, gain, doppler_hz)| Path::new(delay, f64::from(gain), doppler_hz / rate));
    impaired(iq, &DopplerPaths::new(paths), 0)
}

/// `signal` with white noise `snr_db` below its mean power over the whole sampled band.
pub fn at_snr(signal: &[Complex<f32>], snr_db: f32, seed: u64) -> Vec<Complex<f32>> {
    at_snr_in(signal, f64::from(snr_db), 1.0, seed)
}

/// `signal` with white noise `snr_db` below its mean power, the noise counted over
/// `bandwidth`, a fraction of the sample rate.
pub fn at_snr_in(
    signal: &[Complex<f32>],
    snr_db: f64,
    bandwidth: f64,
    seed: u64,
) -> Vec<Complex<f32>> {
    impaired(signal, &Awgn::for_channel_snr(snr_db, bandwidth), seed)
}

/// Adds white noise of `sigma` per rail.
pub fn add_awgn(iq: &mut [Complex<f32>], sigma: f32, seed: u64) {
    Awgn::with_sigma(f64::from(sigma)).add(iq, &mut Rng::new(seed));
}

/// `len` samples of white noise of `sigma` per rail.
pub fn awgn(len: usize, sigma: f32, seed: u64) -> Vec<Complex<f32>> {
    let mut noise = vec![Complex::default(); len];
    add_awgn(&mut noise, sigma, seed);
    noise
}

pub fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|&v| f64::from(v) * f64::from(v)).sum::<f64>() / x.len() as f64).sqrt() as f32
}

/// Under `cargo xtask sanitize` the decoders run several times slower than the signal they
/// decode, so the real-time gates would measure the instrumentation instead of the code.
pub fn realtime_budget(seconds: f64) -> f64 {
    if cfg!(sanitized) {
        f64::INFINITY
    } else {
        seconds
    }
}

pub const THROUGHPUT_ATTEMPTS: usize = 5;

pub fn fastest_seconds(attempts: usize, mut timed: impl FnMut() -> f64) -> f64 {
    (0..attempts).map(|_| timed()).fold(f64::INFINITY, f64::min)
}

/// Every field a view of `spec` names is one some sample presents, and no sample presents
/// one key twice.
pub fn assert_views_hold(spec: &sdrmm_wire::KindSpec, samples: &[DecoderEvent]) {
    let kind = &spec.entry.kind;
    assert!(!spec.entry.views.is_empty(), "{kind} declares no view");
    let mut shown = std::collections::BTreeSet::new();
    for sample in samples {
        assert_eq!(sample.kind, *kind, "a sample of another kind");
        let view = spec
            .codec
            .present(kind, &sample.data())
            .unwrap_or_else(|error| panic!("{kind} sample reads: {error}"));
        let keys = view.keys();
        let unique: std::collections::BTreeSet<&str> = keys.iter().copied().collect();
        assert_eq!(unique.len(), keys.len(), "{kind} repeats a key: {keys:?}");
        shown.extend(keys.into_iter().map(str::to_owned));
    }
    for view in &spec.entry.views {
        let missing: Vec<&str> = view
            .fields()
            .into_iter()
            .filter(|field| !shown.contains(*field))
            .collect();
        assert!(
            missing.is_empty(),
            "{kind} view names {missing:?}, shown {shown:?}"
        );
    }
}

/// The filter `spec` asks for, built at `rate` for a test that feeds a decoder by hand.
pub fn built_filter(spec: sdrmm_wire::FilterSpec, rate: f64) -> sdrmm_decoder::ChannelFilter {
    sdrmm_decoder::ChannelFilter::new(&spec, rate).expect("a valid channel filter")
}

#[cfg(test)]
mod tests {
    use num_complex::Complex;
    use sdrmm_decoder::{AUDIO_RATE, Channel, ChannelError, ChannelOutputs};
    use sdrmm_wire::ChannelSettings;

    use sdrmm_modem_test_support::ber::{
        impair::{Awgn, Impairment},
        rng::Rng,
    };

    use super::{add_awgn, at_snr, at_snr_in, run_chunked};

    struct Echo;

    impl Channel for Echo {
        fn apply(
            &mut self,
            _settings: ChannelSettings,
            _out: &mut ChannelOutputs,
        ) -> Result<(), ChannelError> {
            Ok(())
        }

        fn process(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs) {
            out.audio_rate = AUDIO_RATE;
            out.audio_pcm.extend(iq.iter().map(|sample| sample.re));
        }
    }

    #[test]
    fn ragged_chunks_feed_every_sample_once_in_order() {
        let iq: Vec<Complex<f32>> = (0..20_000).map(|n| Complex::new(n as f32, 0.0)).collect();
        let (audio, events) = run_chunked(&mut Echo, &iq);
        assert!(events.is_empty());
        assert!(audio.iter().zip(&iq).all(|(pcm, sample)| *pcm == sample.re));
        assert_eq!(audio.len(), iq.len());
    }

    #[test]
    fn awgn_is_the_calibrated_generator() {
        let mut ours = vec![Complex::new(0.5f32, -0.25); 4_096];
        let mut calibrated = ours.clone();
        add_awgn(&mut ours, 0.25, 0x5eed);
        Awgn::with_sigma(0.25).apply(&mut calibrated, &mut Rng::new(0x5eed));
        assert!(ours == calibrated, "add_awgn left the calibrated generator");
    }

    #[test]
    fn at_snr_sets_the_noise_against_the_mean_power() {
        let signal = vec![Complex::new(2.0f32, 0.0); 200_000];
        let noisy = at_snr(&signal, 10.0, 3);
        let noise: f64 = noisy
            .iter()
            .zip(&signal)
            .map(|(n, s)| f64::from((n - s).norm_sqr()))
            .sum::<f64>()
            / signal.len() as f64;
        let snr_db = 10.0 * (4.0 / noise).log10();
        assert!((snr_db - 10.0).abs() < 0.05, "measured {snr_db} dB");
    }

    #[test]
    fn a_narrower_band_takes_proportionally_more_noise() {
        let signal = vec![Complex::new(1.0f32, 0.0); 200_000];
        let noise_power = |band: f64| {
            at_snr_in(&signal, 6.0, band, 9)
                .iter()
                .map(|s| f64::from((s - Complex::new(1.0, 0.0)).norm_sqr()))
                .sum::<f64>()
                / signal.len() as f64
        };
        let ratio_db = 10.0 * (noise_power(0.25) / noise_power(1.0)).log10();
        assert!((ratio_db - 6.02).abs() < 0.1, "ratio {ratio_db} dB");
    }
}
