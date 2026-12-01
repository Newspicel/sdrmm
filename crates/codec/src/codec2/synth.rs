//! Sinusoidal synthesis of one 10 ms subframe: harmonic amplitudes from the LPC spectrum,
//! phases from a pulse train through the same filter, then an inverse FFT and overlap-add.

use std::f32::consts::{PI, TAU};

use num_complex::Complex;

use super::{
    MAX_HARMONICS, Pitch, SUBFRAME_SAMPLES, Subframe,
    fft::{BINS, Direction, RealFft, SIZE, Spectrum, ZERO, mirrored},
    lsp::{self, ORDER},
};

const RADIANS_PER_BIN: f32 = TAU / SIZE as f32;
const POSTFILTER_BETA: f32 = 0.2;
const POSTFILTER_GAMMA: f32 = 0.5;
/// 3 dB on the first 1 kHz, which the LPC post filter dulls.
const BASS_BOOST: f32 = 1.4 * 1.4;
const BASS_BINS: usize = SIZE / 8;
/// A fundamental under 150 Hz, where the LPC fit overstates the first harmonic.
const LOW_PITCH: f32 = PI * 150.0 / 4000.0;
const LOW_PITCH_FIRST_HARMONIC: f32 = 0.032;
const BACKGROUND_CEILING_DB: f32 = 40.0;
const BACKGROUND_RATE: f32 = 0.1;
const BACKGROUND_MARGIN_DB: f32 = 6.0;
const NOISE_MAX: f32 = 32767.0;
const LOUDEST: f32 = 30000.0;
const FULL_SCALE: f32 = 32767.0;

/// The reference's linear congruential noise, one stream per decoder.
#[derive(Clone)]
pub(super) struct Noise(u64);

impl Noise {
    const fn new() -> Self {
        Self(1)
    }

    fn draw(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (self.0 / 65_536 % 32_768) as f32
    }
}

struct Harmonics {
    pitch: Pitch,
    count: usize,
    amplitude: [f32; MAX_HARMONICS],
    phase: [f32; MAX_HARMONICS],
}

impl Harmonics {
    fn new(pitch: Pitch) -> Self {
        Self {
            pitch,
            count: pitch.harmonics(),
            amplitude: [0.0; MAX_HARMONICS],
            phase: [0.0; MAX_HARMONICS],
        }
    }

    /// The FFT bin `harmonics` fundamentals up.
    fn bin(&self, harmonics: f32) -> usize {
        (harmonics * self.pitch.wo / RADIANS_PER_BIN + 0.5) as usize
    }
}

pub(super) struct Synth {
    forward: RealFft,
    inverse: RealFft,
    window: [f32; 2 * SUBFRAME_SAMPLES],
    overlap: [f32; 2 * SUBFRAME_SAMPLES],
    excitation_phase: f32,
    background_db: f32,
    pub(super) noise: Noise,
}

/// The trapezoid two overlapping subframes add to one under, summed as the reference sums it.
fn window() -> [f32; 2 * SUBFRAME_SAMPLES] {
    let step = 1.0 / SUBFRAME_SAMPLES as f32;
    let mut window = [0.0; 2 * SUBFRAME_SAMPLES];
    let (rise, fall) = window.split_at_mut(SUBFRAME_SAMPLES);
    let mut level = 0.0;
    for sample in rise {
        *sample = level;
        level += step;
    }
    level = 1.0;
    for sample in fall {
        *sample = level;
        level -= step;
    }
    window
}

impl Synth {
    pub(super) fn new() -> Self {
        Self {
            forward: RealFft::new(Direction::Forward),
            inverse: RealFft::new(Direction::Inverse),
            window: window(),
            overlap: [0.0; 2 * SUBFRAME_SAMPLES],
            excitation_phase: 0.0,
            background_db: 0.0,
            noise: Noise::new(),
        }
    }

    pub(super) fn subframe(&mut self, subframe: &Subframe, speech: &mut [i16; SUBFRAME_SAMPLES]) {
        let lpc = lsp::to_lpc(&subframe.lsps);
        let mut filter = [ZERO; BINS + 1];
        self.forward.forward(&lpc, &mut filter);
        let mut harmonics = Harmonics::new(subframe.pitch);
        self.amplitudes(&lpc, &filter, subframe.energy, &mut harmonics);
        self.phases(&filter, &mut harmonics);
        self.unvoice_background(&mut harmonics);
        self.overlap_add(&harmonics);
        let (now, _) = self.overlap.split_at_mut(SUBFRAME_SAMPLES);
        protect_ears(now);
        for (out, &sample) in speech.iter_mut().zip(&*now) {
            *out = if sample > FULL_SCALE {
                i16::MAX
            } else if sample < -FULL_SCALE {
                -i16::MAX
            } else {
                sample as i16
            };
        }
    }

    /// Each harmonic's amplitude: the root of the LPC power spectrum summed over its band.
    fn amplitudes(
        &self,
        lpc: &[f32; ORDER + 1],
        filter: &Spectrum,
        energy: f32,
        harmonics: &mut Harmonics,
    ) {
        let mut power = [0.0_f32; BINS];
        for (power, bin) in power.iter_mut().zip(filter) {
            *power = 1.0 / (bin.re * bin.re + bin.im * bin.im + 1E-6);
        }
        self.sharpen_formants(&mut power, lpc, energy);
        for index in 0..harmonics.count {
            let harmonic = (index + 1) as f32;
            let from = harmonics.bin(harmonic - 0.5);
            let to = harmonics.bin(harmonic + 0.5).min(BINS);
            let mut band = 0.0_f32;
            for power in power.iter().take(to).skip(from) {
                band += power;
            }
            harmonics.amplitude[index] = band.sqrt();
        }
        if harmonics.pitch.wo < LOW_PITCH {
            harmonics.amplitude[0] *= LOW_PITCH_FIRST_HARMONIC;
        }
    }

    /// The LPC post filter: weights the power spectrum by itself to deepen the valleys between
    /// formants, at the energy the frame carries.
    fn sharpen_formants(&self, power: &mut [f32; BINS], lpc: &[f32; ORDER + 1], energy: f32) {
        let mut weighted = *lpc;
        let mut bandwidth = POSTFILTER_GAMMA;
        for tap in &mut weighted[1..] {
            *tap *= bandwidth;
            bandwidth *= POSTFILTER_GAMMA;
        }
        let mut weighting = [ZERO; BINS + 1];
        self.forward.forward(&weighted, &mut weighting);
        let mut before = 1E-4_f32;
        for power in &*power {
            before += power;
        }
        let mut after = 1E-4_f32;
        for (power, bin) in power.iter_mut().zip(&weighting) {
            let combined = ((bin.re * bin.re + bin.im * bin.im) * *power).sqrt();
            let shape = combined.powf(POSTFILTER_BETA);
            *power *= shape * shape;
            after += *power;
        }
        let gain = before / after * energy;
        for power in &mut *power {
            *power *= gain;
        }
        for power in &mut power[..BASS_BINS] {
            *power *= BASS_BOOST;
        }
    }

    /// Each harmonic's phase: a pitch pulse train, or noise when unvoiced, through the LPC
    /// synthesis filter.
    fn phases(&mut self, filter: &Spectrum, harmonics: &mut Harmonics) {
        self.excitation_phase += harmonics.pitch.wo * SUBFRAME_SAMPLES as f32;
        self.excitation_phase -= TAU * (self.excitation_phase / TAU + 0.5).floor();
        for index in 0..harmonics.count {
            let harmonic = (index + 1) as f32;
            let response = mirrored(filter[harmonics.bin(harmonic).min(BINS)]);
            let angle = if harmonics.pitch.voiced {
                self.excitation_phase * harmonic
            } else {
                TAU * self.noise.draw() / NOISE_MAX
            };
            let pulse = Complex::new(angle.cos(), angle.sin());
            let re = response.re * pulse.re - response.im * pulse.im;
            let im = response.im * pulse.re + response.re * pulse.im;
            harmonics.phase[index] = im.atan2(re + 1E-12);
        }
    }

    /// Tracks the background level over quiet voiced subframes and gives the harmonics under
    /// it a random phase, so noise between formants does not ring as a tone.
    fn unvoice_background(&mut self, harmonics: &mut Harmonics) {
        if !harmonics.pitch.voiced {
            return;
        }
        let mut energy = 1E-12_f32;
        for amplitude in &harmonics.amplitude[..harmonics.count] {
            energy += amplitude * amplitude;
        }
        let level_db = 10.0 * (energy / harmonics.count as f32).log10();
        if level_db < BACKGROUND_CEILING_DB {
            self.background_db =
                self.background_db * (1.0 - BACKGROUND_RATE) + level_db * BACKGROUND_RATE;
        }
        let threshold = 10.0_f32.powf((self.background_db + BACKGROUND_MARGIN_DB) / 20.0);
        let phases = harmonics.phase.iter_mut().take(harmonics.count);
        for (phase, &amplitude) in phases.zip(&harmonics.amplitude) {
            if amplitude < threshold {
                *phase = TAU / NOISE_MAX * self.noise.draw();
            }
        }
    }

    fn overlap_add(&mut self, harmonics: &Harmonics) {
        self.overlap
            .copy_within(SUBFRAME_SAMPLES..2 * SUBFRAME_SAMPLES - 1, 0);
        self.overlap[SUBFRAME_SAMPLES - 1] = 0.0;
        let mut spectrum = [ZERO; BINS + 1];
        for index in 0..harmonics.count {
            let harmonic = (index + 1) as f32;
            let bin =
                ((harmonic * harmonics.pitch.wo * SIZE as f32 / TAU + 0.5) as usize).min(BINS - 1);
            let (amplitude, phase) = (harmonics.amplitude[index], harmonics.phase[index]);
            spectrum[bin] = Complex::new(amplitude * phase.cos(), amplitude * phase.sin());
        }
        let mut signal = [0.0; SIZE];
        self.inverse.inverse(&spectrum, &mut signal);
        let (onward, before) = signal.split_at(SIZE - SUBFRAME_SAMPLES + 1);
        let (ending, starting) = self.overlap.split_at_mut(SUBFRAME_SAMPLES - 1);
        let (rising, falling) = self.window.split_at(SUBFRAME_SAMPLES - 1);
        for ((sample, &wave), &weight) in ending.iter_mut().zip(before).zip(rising) {
            *sample += wave * weight;
        }
        for ((sample, &wave), &weight) in starting.iter_mut().zip(onward).zip(falling) {
            *sample = wave * weight;
        }
    }
}

/// Turns a subframe that bit errors drove past [`LOUDEST`] down by twice its excess.
fn protect_ears(speech: &mut [f32]) {
    let mut peak = 0.0_f32;
    for &sample in &*speech {
        if sample > peak {
            peak = sample;
        }
    }
    let over = peak / LOUDEST;
    if over > 1.0 {
        let gain = 1.0 / (over * over);
        for sample in speech {
            *sample *= gain;
        }
    }
}
