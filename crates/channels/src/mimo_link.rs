//! The MIMO link encoder: text bursts on two streams, each for a transmit lane of its own.

use num_complex::Complex;
use sdrmm_decoder::encoder::{
    EncoderBase, EncoderError, Modulator, NativeEncoder, NativeModulator, TxPayload,
};
use sdrmm_modem::keying::TxQueue;
use sdrmm_modem::mimo::link::{
    self, MAX_PAYLOAD, Mapping, Mode, Order, RATE_HZ, STREAMS, WIDTH_HZ,
};
use sdrmm_wire::channel::{Control, ParamOption, SettingField};
use sdrmm_wire::form::choice;
use serde::{Deserialize, Serialize};

const TYPE_ID: &str = "mimo_link";
/// Silence on both sides of a burst, so a receiver sees it start and the next stands apart.
const GAP: usize = 256;
const ZERO: Complex<f32> = Complex::new(0.0, 0.0);

/// What the two transmit lanes carry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MimoStreams {
    #[default]
    Two,
    OneTwice,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MimoPoints {
    #[default]
    Qpsk,
    Qam16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MimoLinkEncoderSettings {
    pub streams: MimoStreams,
    pub points: MimoPoints,
}

impl MimoLinkEncoderSettings {
    const fn mode(self) -> Mode {
        Mode {
            mapping: match self.streams {
                MimoStreams::Two => Mapping::Multiplex,
                MimoStreams::OneTwice => Mapping::Diversity,
            },
            order: match self.points {
                MimoPoints::Qpsk => Order::Qpsk,
                MimoPoints::Qam16 => Order::Qam16,
            },
        }
    }
}

pub struct MimoLinkModulator {
    mode: Mode,
    tx: link::Modulator,
    burst: [Vec<Complex<f32>>; STREAMS],
    /// Whole frames waiting to go out, one sample of each stream in turn.
    pending: TxQueue<Complex<f32>>,
}

impl NativeModulator for MimoLinkModulator {
    type Settings = MimoLinkEncoderSettings;

    fn rate_hz() -> f64 {
        RATE_HZ
    }

    fn streams() -> u32 {
        STREAMS as u32
    }

    fn new(settings: &MimoLinkEncoderSettings) -> Result<Self, EncoderError> {
        Ok(Self {
            mode: settings.mode(),
            tx: link::Modulator::new(),
            burst: [Vec::new(), Vec::new()],
            pending: TxQueue::new(TYPE_ID, RATE_HZ * STREAMS as f64),
        })
    }
}

impl Modulator for MimoLinkModulator {
    fn submit(&mut self, payload: TxPayload) -> Result<(), EncoderError> {
        let frame = payload.frame(TYPE_ID)?;
        for stream in &mut self.burst {
            stream.clear();
        }
        self.tx
            .burst(&frame, self.mode, &mut self.burst)
            .map_err(|error| EncoderError::message(TYPE_ID, error.to_string()))?;
        let [first, second] = &self.burst;
        self.pending.accept((first.len() + 2 * GAP) * STREAMS)?;
        let quiet = || std::iter::repeat_n(ZERO, GAP * STREAMS);
        let frames = first.iter().zip(second).flat_map(|(a, b)| [*a, *b]);
        self.pending.extend(quiet().chain(frames).chain(quiet()));
        Ok(())
    }

    fn generate(&mut self, out: &mut [Complex<f32>]) -> usize {
        let whole = out.len() / STREAMS * STREAMS;
        let mut written = 0;
        for slot in &mut out[..whole] {
            let Some(sample) = self.pending.pop() else {
                break;
            };
            *slot = sample;
            written += 1;
        }
        written
    }
}

#[derive(Debug, Deserialize)]
struct MimoLinkMessage {
    text: String,
}

fn message_form() -> Vec<SettingField> {
    vec![SettingField::new("text", "Text", Control::text("Hello")).title("What the burst carries")]
}

fn compose(message: &serde_json::Value) -> Result<TxPayload, EncoderError> {
    let message: MimoLinkMessage = serde_json::from_value(message.clone())
        .map_err(|error| EncoderError::message(TYPE_ID, error.to_string()))?;
    if message.text.is_empty() || message.text.len() > MAX_PAYLOAD {
        return Err(EncoderError::message(
            TYPE_ID,
            format!("a burst carries 1 to {MAX_PAYLOAD} bytes of text"),
        ));
    }
    Ok(TxPayload::Frame(message.text.into_bytes()))
}

fn form() -> Vec<SettingField> {
    vec![
        SettingField::new(
            "streams",
            "Streams",
            choice(vec![
                ParamOption::new(MimoStreams::Two, "Two")
                    .title("Two streams at once: twice the rate"),
                ParamOption::new(MimoStreams::OneTwice, "One, twice")
                    .title("One stream over both antennas: it survives a path fading out"),
            ]),
        )
        .title("What the two transmit lanes carry"),
        SettingField::new(
            "points",
            "Points",
            choice(vec![
                ParamOption::new(MimoPoints::Qpsk, "QPSK"),
                ParamOption::new(MimoPoints::Qam16, "16-QAM"),
            ]),
        )
        .title("Constellation"),
    ]
}

pub(crate) fn mimo_link_encoder() -> NativeEncoder<MimoLinkEncoderSettings> {
    NativeEncoder::new::<MimoLinkModulator>(
        EncoderBase {
            type_id: TYPE_ID,
            name: "MIMO link",
            summary: "Text bursts on two transmit lanes",
        },
        |_| WIDTH_HZ,
    )
    .form(form)
    .messages(message_form, compose)
}

#[cfg(test)]
mod tests {
    use sdrmm_decoder::encoder::{Encoder, burst};
    use sdrmm_modem::mimo::link::Demodulator;

    use super::*;

    fn sent(settings: MimoLinkEncoderSettings, text: &str) -> [Vec<Complex<f32>>; STREAMS] {
        let mut tx = MimoLinkModulator::new(&settings).expect("a modulator");
        tx.submit(compose(&serde_json::json!({ "text": text })).expect("a payload"))
            .expect("queued");
        let frames = burst(&mut tx);
        assert_eq!(frames.len() % STREAMS, 0);
        let stream = |index: usize| {
            frames
                .iter()
                .skip(index)
                .step_by(STREAMS)
                .copied()
                .collect()
        };
        [stream(0), stream(1)]
    }

    #[test]
    fn a_message_leaves_as_two_streams_a_receiver_takes_apart() {
        for settings in [
            MimoLinkEncoderSettings::default(),
            MimoLinkEncoderSettings {
                streams: MimoStreams::OneTwice,
                points: MimoPoints::Qam16,
            },
        ] {
            let [first, second] = sent(settings, "two antennas, one message");
            assert_ne!(first, second);
            let mut rx = Demodulator::new(STREAMS).expect("a receiver");
            let mut got = Vec::new();
            rx.push(&[&first, &second], &mut |burst| {
                got.push((burst.payload.map(<[u8]>::to_vec), burst.mode));
            });
            assert_eq!(
                got,
                [(Some(b"two antennas, one message".to_vec()), settings.mode())]
            );
        }
    }

    #[test]
    fn the_encoder_says_it_sends_two_streams_and_refuses_what_does_not_fit() {
        let encoder = mimo_link_encoder();
        let descriptor = encoder.descriptor();
        assert_eq!(descriptor.streams, 2);
        assert_eq!(descriptor.rate_hz, RATE_HZ);
        assert!(descriptor.bandwidth_hz < RATE_HZ);
        assert!(compose(&serde_json::json!({ "text": "" })).is_err());
        let long = "x".repeat(MAX_PAYLOAD + 1);
        assert!(compose(&serde_json::json!({ "text": long })).is_err());
        let mut tx = MimoLinkModulator::new(&MimoLinkEncoderSettings::default()).expect("built");
        assert!(tx.submit(TxPayload::Audio(vec![0.0])).is_err());
        let mut out = [ZERO; 7];
        assert_eq!(tx.generate(&mut out), 0);
    }
}
