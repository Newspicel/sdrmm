//! A DMR voice call from an audio wire: link control headers, AMBE+2 superframes, a terminator.

use std::sync::Arc;

use sdrmm_codec::voice::encode::{HalfRateEncoder, HalfRateInfo};
use sdrmm_decoder::{
    AUDIO_RATE,
    encoder::{
        EncoderBase, EncoderError, Modulator, NativeEncoder, NativeModulator, TxPayload,
        settings_within, tx_limiter,
    },
};
use sdrmm_dsp::Limiter;
use sdrmm_modem::keying::TxQueue;
use sdrmm_wire::{Control, SettingField};
use serde::{Deserialize, Serialize};

use super::{
    DEFAULT_TALKGROUP, DmrCallType, Sample, Station, addressed,
    keyer::{Bursts, Keyer},
    mask, refused,
    secret::{Indicators, Secrecy, Secret},
    to_field,
};
use crate::dmr::{
    BANDWIDTH_HZ, DT_PI_HEADER, INPUT_RATE_HZ,
    air::{
        Activity, BURSTS_PER_SUPERFRAME, Call, Embedded, FRAMES_PER_BURST, MAX_ALIAS,
        alias_link_controls, data_burst, pi_header, socket, terminator, voice_burst, voice_header,
    },
    privacy::{CipherKey, Encipher, MOTOROLA, SILENCE},
};

const TYPE_ID: &str = "dmr";
const FRAMES_PER_S: f64 = 50.0;
const SAMPLES_PER_FRAME: usize = AUDIO_RATE as usize / FRAMES_PER_S as usize;
/// Two bursts ahead of the voice, the time its first superframe takes to encode.
const HEADERS: usize = 2;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DmrEncoderSettings {
    #[serde(flatten)]
    pub station: Station,
    pub call: DmrCallType,
    pub to: u32,
    pub alias: String,
    #[serde(flatten)]
    pub secrecy: Secrecy,
}

impl Default for DmrEncoderSettings {
    fn default() -> Self {
        Self {
            station: Station::default(),
            call: DmrCallType::default(),
            to: DEFAULT_TALKGROUP,
            alias: String::new(),
            secrecy: Secrecy::default(),
        }
    }
}

impl DmrEncoderSettings {
    fn talk(&self) -> Result<Talk, String> {
        if let Some(reason) = self.station.refusal() {
            return Err(reason);
        }
        let (group, destination) = addressed(self.call, self.to)?;
        let secret = self.secrecy.secret()?;
        let call = Call {
            color_code: self.station.color_code,
            group,
            encrypted: match &secret {
                Secret::None => false,
                Secret::Basic(_) | Secret::Keyed(..) => true,
                Secret::Scrambled(scrambler) => scrambler.vendor().is_some(),
            },
            destination,
            source: self.station.my_id,
        };
        let lc = match &secret {
            Secret::None => call.link_control(),
            Secret::Basic(_) | Secret::Keyed(..) => call.vendor_link_control(MOTOROLA),
            Secret::Scrambled(scrambler) => scrambler.vendor().map_or_else(
                || call.link_control(),
                |vendor| call.vendor_link_control(vendor),
            ),
        };
        let mut embedded = vec![Embedded::new(&lc)];
        let alias = self.alias.trim();
        if !alias.is_empty() {
            let blocks = alias_link_controls(alias)
                .ok_or("an alias holds 31 characters, 13 outside ASCII")?;
            embedded.extend(blocks.iter().map(|lc| Embedded::new(lc)));
        }
        if let Secret::Keyed(key_id, key) = &secret {
            embedded = embedded
                .into_iter()
                .map(|lc| lc.naming_key(key.algorithm(), *key_id))
                .collect();
        }
        Ok(Talk {
            call,
            lc,
            embedded,
            secret,
        })
    }
}

/// What every call of one set of settings has in common.
struct Talk {
    call: Call,
    lc: Vec<bool>,
    embedded: Vec<Embedded>,
    secret: Secret,
}

#[derive(Clone, Copy)]
enum Stage {
    Idle,
    Header(usize),
    Voice(usize),
}

/// The calls one modulator makes, a burst at a time.
struct Voice {
    talk: Talk,
    encoder: HalfRateEncoder,
    fresh: Vec<HalfRateInfo>,
    frames: TxQueue<HalfRateInfo>,
    stage: Stage,
    headers: [Vec<bool>; HEADERS],
    cipher: Encipher,
    superframe: usize,
    indicators: Indicators,
    fault: Option<String>,
}

impl Voice {
    fn new(talk: Talk) -> Self {
        Self {
            talk,
            encoder: HalfRateEncoder::new(),
            fresh: Vec::new(),
            frames: TxQueue::new(TYPE_ID, FRAMES_PER_S),
            stage: Stage::Idle,
            headers: Default::default(),
            cipher: Encipher::Clear,
            superframe: 0,
            indicators: Indicators::default(),
            fault: None,
        }
    }

    fn hear(&mut self, pcm: &[f32]) -> Result<(), EncoderError> {
        if let Some(reason) = self.fault.take() {
            return Err(EncoderError::message(TYPE_ID, reason));
        }
        self.frames.accept(pcm.len().div_ceil(SAMPLES_PER_FRAME))?;
        self.encoder
            .push(pcm, &mut self.fresh)
            .map_err(|error| EncoderError::message(TYPE_ID, error.to_string()))?;
        self.frames.extend(self.fresh.drain(..));
        Ok(())
    }

    /// Whether the speaker has stopped, with what the vocoder still held queued.
    fn ran_dry(&mut self) -> bool {
        if self.frames.len() < FRAMES_PER_BURST {
            if let Err(error) = self.encoder.flush(&mut self.fresh) {
                self.fault = Some(error.to_string());
            }
            self.frames.extend(self.fresh.drain(..));
        }
        self.frames.is_empty()
    }

    fn begin(&mut self) {
        let Talk {
            call, lc, secret, ..
        } = &self.talk;
        let header = voice_header(call.color_code, lc);
        self.headers = [header.clone(), header];
        self.cipher = match secret {
            Secret::None => Encipher::Clear,
            Secret::Basic(key) => Encipher::Basic(*key),
            Secret::Scrambled(scrambler) => Encipher::Scrambled {
                scrambler: Arc::clone(scrambler),
                position: 0,
            },
            Secret::Keyed(key_id, key) => {
                let mi = self.indicators.draw();
                let header = pi_header(call, key.air_algorithm(), *key_id, mi);
                self.headers[1] = data_burst(call.color_code, DT_PI_HEADER, &header);
                Encipher::keyed(CipherKey::clone(key), mi)
            }
        };
        self.superframe = 0;
    }

    fn voice(&mut self, index: usize) -> Vec<bool> {
        self.ran_dry();
        let frames = std::array::from_fn(|_| {
            let frame = self.frames.pop().unwrap_or(SILENCE);
            self.cipher.frame(frame)
        });
        let mut coded = socket(&frames);
        self.cipher.socket(&mut coded);
        let embedded = &self.talk.embedded[self.superframe % self.talk.embedded.len()];
        let burst = voice_burst(
            self.talk.call.color_code,
            embedded.signalling(index),
            &coded,
        );
        let next = (index + 1) % BURSTS_PER_SUPERFRAME;
        self.superframe += usize::from(next == 0);
        self.stage = Stage::Voice(next);
        burst
    }
}

impl Bursts for Voice {
    fn next_burst(&mut self) -> Option<Vec<bool>> {
        let index = match self.stage {
            Stage::Idle if self.frames.is_empty() && !self.encoder.holds() => return None,
            Stage::Idle => {
                self.begin();
                0
            }
            Stage::Header(index) => index,
            Stage::Voice(index) => {
                if index == 0 && self.ran_dry() {
                    self.stage = Stage::Idle;
                    return Some(terminator(self.talk.call.color_code, &self.talk.lc));
                }
                return Some(self.voice(index));
            }
        };
        self.stage = if index + 1 < HEADERS {
            Stage::Header(index + 1)
        } else {
            Stage::Voice(0)
        };
        Some(std::mem::take(&mut self.headers[index]))
    }

    fn activity(&self) -> Option<Activity> {
        (!matches!(self.stage, Stage::Idle)).then_some(Activity {
            group: self.talk.call.group,
            destination: self.talk.call.destination,
        })
    }
}

pub struct DmrModulator {
    keyer: Keyer,
    limiter: Limiter<f32>,
    voice: Result<Voice, String>,
}

impl NativeModulator for DmrModulator {
    type Settings = DmrEncoderSettings;

    fn rate_hz() -> f64 {
        INPUT_RATE_HZ
    }

    fn new(settings: &DmrEncoderSettings) -> Result<Self, EncoderError> {
        settings_within(TYPE_ID, settings, form)?;
        Ok(Self {
            keyer: Keyer::new(settings.station.framing(), settings.station.color_code),
            limiter: tx_limiter(f64::from(AUDIO_RATE)),
            voice: settings.talk().map(Voice::new),
        })
    }
}

impl Modulator for DmrModulator {
    fn submit(&mut self, payload: TxPayload) -> Result<(), EncoderError> {
        let mut pcm = payload.audio(TYPE_ID)?;
        refused(TYPE_ID, self.voice.as_ref().err())?;
        self.limiter.process(&mut pcm);
        self.voice.as_mut().map_or(Ok(()), |voice| voice.hear(&pcm))
    }

    fn generate(&mut self, out: &mut [Sample]) -> usize {
        self.voice
            .as_mut()
            .map_or(0, |voice| self.keyer.generate(out, voice))
    }
}

pub(crate) fn dmr_encoder() -> NativeEncoder<DmrEncoderSettings> {
    NativeEncoder::new::<DmrModulator>(
        EncoderBase {
            type_id: TYPE_ID,
            name: "DMR",
            summary: "DMR digital voice",
        },
        |_| BANDWIDTH_HZ,
    )
    .masked(|_| mask())
    .form(form)
}

fn form() -> Vec<SettingField> {
    let mut form = Station::form();
    form.extend([
        SettingField::new("call", "Call", Control::choice::<DmrCallType>()),
        to_field().when("call", [DmrCallType::Group, DmrCallType::Private]),
        SettingField::new(
            "alias",
            "Alias",
            Control::bounded_text("Call sign", MAX_ALIAS, false),
        )
        .title("Name shown on the other radio"),
    ]);
    form.extend(Secrecy::form());
    form
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dmr::encoder::secret::DmrPrivacy;

    #[test]
    fn every_superframe_of_a_keyed_call_names_its_key() {
        let mut settings = DmrEncoderSettings {
            station: Station {
                my_id: 7001,
                ..Station::default()
            },
            alias: "Test".to_owned(),
            ..DmrEncoderSettings::default()
        };
        let unnamed = Some((0, vec![false; 32]));
        let last = |settings: &DmrEncoderSettings| -> Vec<_> {
            let talk = settings.talk().expect("talks");
            talk.embedded.iter().map(|lc| lc.signalling(5)).collect()
        };
        assert!(last(&settings).iter().all(|burst| *burst == unnamed));

        settings.secrecy = Secrecy {
            privacy: DmrPrivacy::Enhanced,
            key_id: 137,
            key: "3c9107e25a".to_owned(),
            ..Secrecy::default()
        };
        let named = last(&settings);
        assert!(named.len() > 1);
        assert!(
            named
                .iter()
                .all(|burst| *burst != unnamed && *burst == named[0])
        );
    }
}
