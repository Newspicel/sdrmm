//! The WFM encoder: mono broadcast FM, pre-emphasised audio at full broadcast deviation.

use num_complex::Complex;
use sdrmm_dsp::{Limiter, Preemphasis, RealInterpolator};
use sdrmm_modem::keying::FmKeyer;
use sdrmm_wire::{Control, SettingField};
use serde::{Deserialize, Serialize};

use super::{DECIM_FACTOR, DEEMPHASIS_US, DESCRIPTOR, DEVIATION_HZ, WfmParams, audio_taps};
use sdrmm_decoder::{
    AUDIO_RATE,
    encoder::{
        EncoderBase, EncoderError, Modulator, NativeEncoder, NativeModulator, TxPayload,
        settings_within, tx_limiter,
    },
};

const TYPE_ID: &str = "wfm";

/// Where the pre-emphasis is flat: the receiver's de-emphasis leaves the lowest tones alone.
const EMPHASIS_REFERENCE_HZ: f64 = 0.0;

/// What a WFM encoder sends: the pre-emphasis its listeners undo.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WfmEncoderSettings {
    pub preemphasis_us: f32,
}

impl Default for WfmEncoderSettings {
    fn default() -> Self {
        Self {
            preemphasis_us: WfmParams::default().deemphasis_us,
        }
    }
}

pub struct WfmModulator {
    keyer: FmKeyer,
    preemphasis: Preemphasis,
    interpolator: RealInterpolator,
    limiter: Limiter<f32>,
    raised: Vec<f32>,
}

impl NativeModulator for WfmModulator {
    type Settings = WfmEncoderSettings;

    fn rate_hz() -> f64 {
        DESCRIPTOR.input_rate_hz
    }

    fn new(settings: &WfmEncoderSettings) -> Result<Self, EncoderError> {
        settings_within(TYPE_ID, settings, wfm_encoder_form)?;
        let rate = DESCRIPTOR.input_rate_hz;
        Ok(Self {
            keyer: FmKeyer::new(TYPE_ID, rate, DEVIATION_HZ),
            preemphasis: Preemphasis::new(
                f64::from(AUDIO_RATE),
                settings.preemphasis_us,
                EMPHASIS_REFERENCE_HZ,
            ),
            interpolator: RealInterpolator::new(&audio_taps(rate), DECIM_FACTOR),
            limiter: tx_limiter(rate),
            raised: Vec::new(),
        })
    }
}

impl Modulator for WfmModulator {
    fn submit(&mut self, payload: TxPayload) -> Result<(), EncoderError> {
        let mut pcm = payload.audio(TYPE_ID)?;
        self.keyer.accept(pcm.len() * DECIM_FACTOR)?;
        self.preemphasis.process(&mut pcm);
        self.interpolator.process(&pcm, &mut self.raised);
        self.limiter.process(&mut self.raised);
        self.keyer.extend(&self.raised);
        Ok(())
    }

    fn generate(&mut self, out: &mut [Complex<f32>]) -> usize {
        self.keyer.generate(out)
    }
}

pub(crate) fn wfm_encoder() -> NativeEncoder<WfmEncoderSettings> {
    NativeEncoder::new::<WfmModulator>(
        EncoderBase {
            type_id: TYPE_ID,
            name: "WFM (broadcast)",
            summary: "Mono broadcast FM audio",
        },
        |_| DESCRIPTOR.bandwidth_hz,
    )
    .form(wfm_encoder_form)
}

fn wfm_encoder_form() -> Vec<SettingField> {
    vec![
        SettingField::new(
            "preemphasis_us",
            "Pre-emph",
            Control::values(&DEEMPHASIS_US, |us| format!("{us} µs")),
        )
        .title("Pre-emphasis: 50 µs in most of the world, 75 µs in the Americas and South Korea"),
    ]
}

#[cfg(test)]
mod tests {
    use sdrmm_decoder::{
        ChannelCtx, NativeChannel,
        encoder::{Carries, generic_mask, mask_meter, play},
    };
    use sdrmm_decoder_test_support::{dominant_tone, rms, run_ragged, settings};
    use sdrmm_modem::{keying::MAX_QUEUE_S, synth::tone_audio};
    use sdrmm_wire::ChannelParams;

    use super::*;
    use crate::wfm::WfmChannel;

    const AUDIO_HZ: f64 = 48_000.0;
    const RATE: f64 = 240_000.0;

    fn sent(preemphasis_us: f32, tone_hz: f64, level: f32) -> Vec<Complex<f32>> {
        let mut tx = WfmModulator::new(&WfmEncoderSettings { preemphasis_us }).unwrap();
        let tone = tone_audio(tone_hz, level, AUDIO_HZ, 48_000);
        play(&mut tx, TxPayload::Audio(tone)).unwrap()
    }

    fn heard(iq: &[Complex<f32>], deemphasis_us: f32) -> Vec<f32> {
        let params = ChannelParams::of(&WfmParams {
            deemphasis_us,
            stereo: false,
        })
        .expect("wfm settings");
        let mut rx = WfmChannel::new(ChannelCtx::at(RATE), settings(params)).unwrap();
        run_ragged(&mut rx, iq)[8_000..40_000].to_vec()
    }

    #[test]
    fn tx_round_trips_tones_through_the_decoder_at_their_level() {
        for emphasis_us in DEEMPHASIS_US {
            for tone_hz in [400.0, 1_000.0, 8_000.0] {
                let audio = heard(&sent(emphasis_us, tone_hz, 0.2), emphasis_us);
                let (freq, ratio) = dominant_tone(&audio, AUDIO_HZ);
                assert!((freq - tone_hz).abs() < 5.0, "{tone_hz} Hz came as {freq}");
                assert!(ratio > 10.0, "{tone_hz} Hz: tone-to-rest ratio {ratio}");
                let level = rms(&audio) * std::f32::consts::SQRT_2;
                assert!((level - 0.2).abs() < 0.02, "{tone_hz} Hz at {level}");
            }
        }
    }

    #[test]
    fn tx_makes_five_samples_of_carrier_for_each_of_audio() {
        let ramp = sdrmm_modem::keying::Burst::new(RATE).ramp_len();
        assert_eq!(sent(50.0, 1_000.0, 0.5).len(), 5 * 48_000 + ramp);
    }

    #[test]
    fn tx_never_swings_past_broadcast_deviation() {
        let iq = sent(75.0, 10_000.0, 4.0);
        let limit = std::f64::consts::TAU * DEVIATION_HZ / RATE;
        for pair in iq[1_000..iq.len() - 1_000].windows(2) {
            let turned = f64::from((pair[1] * pair[0].conj()).arg()).abs();
            assert!(turned <= limit * 1.001, "{turned} past {limit}");
        }
    }

    #[test]
    fn tx_keeps_a_loud_tone_inside_its_mask() {
        let mut meter = mask_meter(RATE, &generic_mask(DESCRIPTOR.bandwidth_hz));
        meter.push(&sent(50.0, 1_000.0, 1.0));
        let judged = meter.mask_margin().expect("a margin");
        assert!(judged.margin_db > 0.0, "{judged:?}");
    }

    #[test]
    fn tx_refuses_a_frame_a_backlog_and_an_emphasis_off_its_form() {
        let mut tx = WfmModulator::new(&WfmEncoderSettings::default()).unwrap();
        assert!(matches!(
            tx.submit(TxPayload::Frame(vec![0x7E])),
            Err(EncoderError::WrongPayload {
                takes: Carries::Audio,
                ..
            })
        ));
        let over = (MAX_QUEUE_S * AUDIO_HZ) as usize + 1;
        assert!(matches!(
            tx.submit(TxPayload::Audio(vec![0.0; over])),
            Err(EncoderError::Backlog(_))
        ));
        for preemphasis_us in [0.0, 60.0, f32::NAN] {
            assert!(matches!(
                WfmModulator::new(&WfmEncoderSettings { preemphasis_us }),
                Err(EncoderError::Settings { .. })
            ));
        }
    }
}
