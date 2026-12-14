//! One pulse train as the operator writes it. A code takes the very fields the ISM decoder
//! reports (`coding`, `short_us`, `long_us`, `bits`, `raw`), so a logged code replays as it is.

use sdrmm_decoder::encoder::{EncoderError, TxPayload};
use sdrmm_wire::{Control, NumberSpec, SettingField, labelled};
use serde::{Deserialize, Serialize};

use super::{
    TYPE_ID,
    program::{Alphabet, Body, PulseProgram},
};
use crate::ism::IsmCoding;

const MAX_MARK_US: u32 = 1_000_000;
const MAX_TIMINGS: usize = 4_096;
const MAX_CODE_BITS: u32 = 4_096;
const MAX_REPEATS: u32 = 1_000;
const MAX_PREAMBLE: u32 = 256;
const MAX_ORDER: u32 = 24;
/// The longest de Bruijn stream one message keys, in symbols.
const MAX_SEQUENCE: u64 = 1 << 24;
const DEFAULT_REPEATS: u32 = 4;
const DEFAULT_ORDER: u32 = 8;
const TIMINGS_GAP_US: u32 = 10_000;
const PCM_GAP_UNITS: u32 = 20;
const MANCHESTER_GAP_UNITS: u32 = 8;

/// Where a train's bits come from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PulseSource {
    #[default]
    Code,
    Timings,
    DeBruijn,
}

labelled! {
    PulseSource {
        Code => "Code": "A code as the ISM decoder logs it",
        Timings => "Timings": "Pulse and gap lengths, a pulse first",
        DeBruijn => "de Bruijn": "Every code of a length once",
    }
    Alphabet {
        Binary => "Binary",
        Tristate => "Tristate": "0, 1 and floating, as PT2262 keys them",
        Quaternary => "Quaternary",
    }
}

#[derive(Debug, Deserialize)]
#[serde(default)]
struct PulseMessage {
    source: PulseSource,
    coding: IsmCoding,
    short_us: Option<u32>,
    long_us: Option<u32>,
    pulse_us: Option<u32>,
    bits: u32,
    raw: String,
    timings: String,
    alphabet: Alphabet,
    order: u32,
    preamble: u32,
    sync_us: Option<u32>,
    sync_gap_us: Option<u32>,
    gap_us: Option<u32>,
    repeats: u32,
}

impl Default for PulseMessage {
    fn default() -> Self {
        Self {
            source: PulseSource::Code,
            coding: IsmCoding::Pwm,
            short_us: None,
            long_us: None,
            pulse_us: None,
            bits: 0,
            raw: String::new(),
            timings: String::new(),
            alphabet: Alphabet::Binary,
            order: DEFAULT_ORDER,
            preamble: 0,
            sync_us: None,
            sync_gap_us: None,
            gap_us: None,
            repeats: DEFAULT_REPEATS,
        }
    }
}

fn refused(reason: impl Into<String>) -> EncoderError {
    EncoderError::message(TYPE_ID, reason)
}

fn code_body(raw: &str, bits: u32) -> Result<Body, EncoderError> {
    let digits: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    let digits = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
        .unwrap_or(&digits);
    let nibbles: Vec<u8> = digits
        .chars()
        .map(|c| c.to_digit(16).map(|nibble| nibble as u8))
        .collect::<Option<_>>()
        .ok_or_else(|| refused(format!("`{raw}` is not hex")))?;
    let held = u32::try_from(nibbles.len() * 4).unwrap_or(u32::MAX);
    let bits = if bits == 0 { held } else { bits };
    if bits == 0 || bits > held || bits > MAX_CODE_BITS {
        return Err(refused(format!(
            "a code is 1..={MAX_CODE_BITS} bits within its hex, got {bits} of {held}"
        )));
    }
    let bytes = nibbles
        .chunks(2)
        .map(|pair| pair[0] << 4 | pair.get(1).copied().unwrap_or(0))
        .collect();
    Ok(Body::Code { bytes, bits })
}

fn timings_body(text: &str) -> Result<Body, EncoderError> {
    let list: Vec<u32> = text
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|part| !part.is_empty())
        .map(|part| {
            part.parse::<u32>()
                .ok()
                .filter(|us| (1..=MAX_MARK_US).contains(us))
        })
        .collect::<Option<_>>()
        .ok_or_else(|| refused(format!("timings are 1..={MAX_MARK_US} µs each")))?;
    if list.is_empty() || list.len() > MAX_TIMINGS {
        return Err(refused(format!(
            "timings hold 1..={MAX_TIMINGS} lengths, got {}",
            list.len()
        )));
    }
    Ok(Body::Timings(list))
}

fn de_bruijn_body(alphabet: Alphabet, order: u32) -> Result<Body, EncoderError> {
    let symbols = u64::from(alphabet.size()).checked_pow(order);
    if !(1..=MAX_ORDER).contains(&order) || symbols.is_none_or(|n| n > MAX_SEQUENCE) {
        return Err(refused(format!(
            "a de Bruijn order is 1..={MAX_ORDER} and at most {MAX_SEQUENCE} symbols"
        )));
    }
    Ok(Body::DeBruijn { alphabet, order })
}

fn checked_us(us: u32, what: &str) -> Result<u32, EncoderError> {
    if us <= MAX_MARK_US {
        Ok(us)
    } else {
        Err(refused(format!(
            "{what} is at most {MAX_MARK_US} µs, got {us}"
        )))
    }
}

/// Short, long and PPM pulse lengths, checked against what the coding needs.
fn timing(message: &PulseMessage, timings: bool) -> Result<(u32, u32, u32), EncoderError> {
    let short = checked_us(message.short_us.unwrap_or(0), "short")?;
    let long = checked_us(message.long_us.unwrap_or(short), "long")?;
    let pulse = checked_us(message.pulse_us.unwrap_or(short), "pulse")?;
    if timings {
        return Ok((short.max(1), long.max(1), pulse.max(1)));
    }
    if short == 0 || pulse == 0 {
        return Err(refused("a code needs a short length"));
    }
    let two_lengths = matches!(message.coding, IsmCoding::Pwm | IsmCoding::Ppm);
    if two_lengths && long <= short {
        return Err(refused(format!(
            "{} needs a long length past the short, got {short}/{long} µs",
            message.coding.label()
        )));
    }
    Ok((short, long, pulse))
}

/// A row gap the ISM decoder reads as the end of a row but not of the train.
fn auto_gap_us(coding: IsmCoding, timings: bool, (short, long, _): (u32, u32, u32)) -> u32 {
    if timings {
        return TIMINGS_GAP_US;
    }
    match coding {
        IsmCoding::Pwm => 3 * (short + long),
        IsmCoding::Ppm => 3 * long,
        IsmCoding::Pcm => PCM_GAP_UNITS * short,
        IsmCoding::Manchester => MANCHESTER_GAP_UNITS * short,
    }
}

fn program(message: &PulseMessage) -> Result<PulseProgram, EncoderError> {
    let body = match message.source {
        PulseSource::Code => code_body(&message.raw, message.bits)?,
        PulseSource::Timings => timings_body(&message.timings)?,
        PulseSource::DeBruijn => de_bruijn_body(message.alphabet, message.order)?,
    };
    let timings = matches!(body, Body::Timings(_));
    let timing = timing(message, timings)?;
    if !(1..=MAX_REPEATS).contains(&message.repeats) || message.preamble > MAX_PREAMBLE {
        return Err(refused(format!(
            "repeats are 1..={MAX_REPEATS} and a preamble at most {MAX_PREAMBLE} pulses"
        )));
    }
    let sync_pulse = checked_us(message.sync_us.unwrap_or(0), "sync")?;
    let sync_gap = checked_us(message.sync_gap_us.unwrap_or(0), "sync gap")?;
    let gap = message
        .gap_us
        .unwrap_or_else(|| auto_gap_us(message.coding, timings, timing));
    Ok(PulseProgram {
        body,
        coding: message.coding,
        timing,
        preamble: message.preamble,
        sync: (sync_pulse > 0 || sync_gap > 0).then_some((sync_pulse, sync_gap)),
        gap_us: checked_us(gap, "gap")?,
        repeats: message.repeats,
    })
}

pub(super) fn compose(message: &serde_json::Value) -> Result<TxPayload, EncoderError> {
    let message = PulseMessage::deserialize(message).map_err(|error| refused(error.to_string()))?;
    let program = program(&message)?;
    let frame = serde_json::to_vec(&program).map_err(|error| refused(error.to_string()))?;
    Ok(TxPayload::Frame(frame))
}

fn us(min: f64) -> NumberSpec {
    NumberSpec::new(min, f64::from(MAX_MARK_US), 1.0).unit("µs")
}

fn count(min: f64, max: u32) -> NumberSpec {
    NumberSpec::new(min, f64::from(max), 1.0)
}

const CODED: [PulseSource; 2] = [PulseSource::Code, PulseSource::DeBruijn];

pub(super) fn form() -> Vec<SettingField> {
    vec![
        SettingField::new("source", "Source", Control::choice::<PulseSource>()),
        SettingField::new("raw", "Code", Control::text("hex"))
            .title("The code in hex, as the ISM decoder logs it")
            .when("source", [PulseSource::Code]),
        SettingField::new("bits", "Bits", count(0.0, MAX_CODE_BITS).optional("all"))
            .when("source", [PulseSource::Code]),
        SettingField::new("timings", "Timings", Control::text("350 1050 1050 350"))
            .title("µs, pulse first, then gap, pulse, ...")
            .when("source", [PulseSource::Timings]),
        SettingField::new("alphabet", "Symbols", Control::choice::<Alphabet>())
            .when("source", [PulseSource::DeBruijn]),
        SettingField::new("order", "Length", count(1.0, MAX_ORDER))
            .title("Symbols per code")
            .when("source", [PulseSource::DeBruijn]),
        SettingField::new("coding", "Coding", Control::choice::<IsmCoding>()).when("source", CODED),
        SettingField::new("short_us", "Short", us(1.0))
            .title("Short pulse or gap; the unit for NRZ, half a bit for Manchester")
            .when("source", CODED),
        SettingField::new("long_us", "Long", us(1.0))
            .when("source", CODED)
            .when("coding", [IsmCoding::Pwm, IsmCoding::Ppm]),
        SettingField::new("pulse_us", "Pulse", us(1.0).optional("short"))
            .when("source", CODED)
            .when("coding", [IsmCoding::Ppm]),
        SettingField::new("preamble", "Preamble", count(0.0, MAX_PREAMBLE))
            .title("Short pulses before each row"),
        SettingField::new("sync_us", "Sync", us(0.0).optional("none"))
            .title("Pulse before each row"),
        SettingField::new("sync_gap_us", "Sync gap", us(0.0).optional("none")),
        SettingField::new("gap_us", "Gap", us(0.0).optional("auto")).title("Gap between rows"),
        SettingField::new("repeats", "Repeats", count(1.0, MAX_REPEATS)),
    ]
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn composed(message: &serde_json::Value) -> Result<PulseProgram, EncoderError> {
        let TxPayload::Frame(frame) = compose(message)? else {
            panic!("a pulse train is a frame");
        };
        Ok(serde_json::from_slice(&frame).unwrap())
    }

    #[test]
    fn a_logged_ism_code_composes_as_it_is() {
        let logged = crate::ism::IsmMessage {
            model: crate::ism::UNKNOWN_MODEL.to_owned(),
            coding: IsmCoding::Pwm,
            short_us: Some(380),
            long_us: Some(1_140),
            bits: 25,
            raw: "a5f0c380".to_owned(),
            ..crate::ism::IsmMessage::default()
        };
        let program = composed(&serde_json::to_value(&logged).unwrap()).unwrap();
        assert_eq!(
            program.body,
            Body::Code {
                bytes: vec![0xa5, 0xf0, 0xc3, 0x80],
                bits: 25
            }
        );
        assert_eq!(program.timing, (380, 1_140, 380));
        assert_eq!(program.gap_us, 3 * (380 + 1_140));
        assert_eq!(program.repeats, DEFAULT_REPEATS);
    }

    #[test]
    fn timings_parse_with_spaces_or_commas() {
        let program =
            composed(&json!({"source": "timings", "timings": "350, 1050 1050,350"})).unwrap();
        assert_eq!(program.body, Body::Timings(vec![350, 1_050, 1_050, 350]));
        assert_eq!(program.gap_us, TIMINGS_GAP_US);
    }

    #[test]
    fn a_message_the_train_cannot_carry_is_refused() {
        for message in [
            json!({"raw": "zz", "short_us": 300, "long_us": 900}),
            json!({"raw": "ff", "bits": 9, "short_us": 300, "long_us": 900}),
            json!({"raw": "ff", "long_us": 900}),
            json!({"raw": "ff", "short_us": 900, "long_us": 300}),
            json!({"raw": "ff", "short_us": 300, "long_us": 900, "repeats": 0}),
            json!({"source": "timings", "timings": "300 0"}),
            json!({"source": "timings", "timings": ""}),
            json!({"source": "de_bruijn", "order": 25, "short_us": 300, "long_us": 900}),
            json!({"source": "de_bruijn", "alphabet": "quaternary", "order": 13, "short_us": 300, "long_us": 900}),
        ] {
            assert!(
                matches!(composed(&message), Err(EncoderError::Message { .. })),
                "{message}"
            );
        }
    }

    #[test]
    fn nrz_and_manchester_need_only_the_unit() {
        for coding in ["pcm", "manchester"] {
            let program =
                composed(&json!({"raw": "f0", "coding": coding, "short_us": 250})).unwrap();
            assert_eq!(program.timing, (250, 250, 250));
        }
    }
}
