//! How much speech a finished clip carries, told by the same detector the voice gate uses.

use earshot::Detector;

use super::speech::{SAMPLE_RATE_HZ, SpeechError, to_model_rate};
use crate::measure::level::{LEVEL_FLOOR_DB, power_db};

/// Samples the detector scores at once, at the speech rate: 16 ms.
const FRAME: usize = 256;

/// A frame the detector scores this high or higher is speech.
const SPEECH_SCORE: f32 = 0.5;

/// Frames the detector hears before it is believed. earshot 2 scores its first frames high on
/// any input while its recurrent state settles, so it hears the clip's own audio first and
/// steady noise then reads as the noise it is.
const SETTLING_FRAMES: usize = 24;

/// A frame quieter than this carries nothing anyone could have said.
const QUIET_FLOOR_DB: f32 = -55.0;

/// How long someone speaks in `pcm`, in milliseconds.
pub fn voice_ms(pcm: &[f32], rate_hz: u32) -> Result<u64, SpeechError> {
    let narrow = to_model_rate(pcm, rate_hz)?;
    if narrow.len() < FRAME {
        return Ok(0);
    }
    let mut detector = Detector::default_boxed();
    let settling: Vec<f32> = narrow
        .iter()
        .copied()
        .cycle()
        .take(SETTLING_FRAMES * FRAME)
        .collect();
    for frame in settling.as_chunks::<FRAME>().0 {
        detector.predict(frame.as_slice());
    }
    let spoken = narrow
        .as_chunks::<FRAME>()
        .0
        .iter()
        .filter(|frame| {
            let score = detector.predict(frame.as_slice()).as_f32();
            loud(frame.as_slice()) && score >= SPEECH_SCORE
        })
        .count();
    Ok((spoken * FRAME * 1_000 / SAMPLE_RATE_HZ as usize) as u64)
}

fn loud(frame: &[f32]) -> bool {
    let peak = frame
        .iter()
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
    power_db(peak * peak, LEVEL_FLOOR_DB) >= QUIET_FLOOR_DB
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 8_000;

    fn hiss(samples: usize, amplitude: f32) -> Vec<f32> {
        let mut seed = 0x1234_5678u32;
        (0..samples)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                (seed as f32 / u32::MAX as f32 - 0.5) * 2.0 * amplitude
            })
            .collect()
    }

    fn voice(samples: usize) -> Vec<f32> {
        let rate = RATE as f32;
        let (mut a, mut av, mut b, mut bv, mut phase) = (0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32);
        let (w1, w2) = (
            std::f32::consts::TAU * 730.0 / rate,
            std::f32::consts::TAU * 1090.0 / rate,
        );
        let raw: Vec<f32> = (0..samples)
            .map(|i| {
                let last = phase;
                phase = (phase + (120.0 + 30.0 * (i as f32 / rate * 1.3).sin()) / rate).fract();
                let pulse = f32::from(phase < last);
                av = av * 0.993 - w1 * a + pulse;
                a += w1 * av;
                bv = bv * 0.993 - w2 * b + pulse;
                b += w2 * bv;
                a + 0.5 * b
            })
            .collect();
        let peak = raw.iter().fold(0.0f32, |p, s| p.max(s.abs()));
        raw.iter().map(|s| s * 0.5 / peak).collect()
    }

    fn syllables(samples: usize) -> Vec<f32> {
        let rate = RATE as f32;
        let base = voice(samples);
        base.iter()
            .enumerate()
            .map(|(i, s)| {
                let t = i as f32 / rate;
                let syllable = (std::f32::consts::TAU * 3.5 * t).sin().max(0.0);
                let formant = 1.0 + 0.3 * (std::f32::consts::TAU * 1.7 * t).sin();
                s * syllable * formant
            })
            .collect()
    }

    #[test]
    fn speech_is_counted() {
        let spoken = voice_ms(&syllables(RATE as usize * 2), RATE).expect("measure");
        assert!(spoken > 800, "two seconds of speech counted {spoken} ms");
    }

    #[test]
    fn the_noise_a_quiet_channel_carries_is_no_voice() {
        for amplitude in [0.02, 0.005, 0.001] {
            let spoken = voice_ms(&hiss(RATE as usize * 2, amplitude), RATE).expect("measure");
            assert_eq!(spoken, 0, "hiss at {amplitude} counted as speech");
        }
    }

    #[test]
    fn a_steady_tone_is_no_voice() {
        let step = std::f32::consts::TAU * 1_000.0 / RATE as f32;
        let tone: Vec<f32> = (0..RATE as usize * 2)
            .map(|n| 0.5 * (step * n as f32).sin())
            .collect();
        assert_eq!(voice_ms(&tone, RATE).expect("measure"), 0);
    }

    #[test]
    fn silence_is_no_voice() {
        let spoken = voice_ms(&vec![0.0; RATE as usize], RATE).expect("measure");
        assert_eq!(spoken, 0);
    }

    #[test]
    fn a_clip_too_short_to_score_counts_nothing() {
        assert_eq!(voice_ms(&[], RATE).expect("measure"), 0);
        assert_eq!(voice_ms(&[0.5; 32], RATE).expect("measure"), 0);
    }

    #[test]
    fn a_rate_of_zero_is_an_error() {
        assert!(voice_ms(&[0.5; 1_024], 0).is_err());
    }
}
