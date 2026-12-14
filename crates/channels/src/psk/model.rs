use sdrmm_wire::{Capability, EventContract, Hue, KindSpec};
use serde::{Deserialize, Serialize};

use sdrmm_wire::EventKind;
use sdrmm_wire::named;
use sdrmm_wire::present::EventPayload;
use sdrmm_wire::present::Presentation;
use sdrmm_wire::present::fields;
use sdrmm_wire::present::text_of;
use sdrmm_wire::present::text_pane;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PskBaud {
    #[default]
    Psk31,
    Psk63,
    Psk125,
    Psk250,
}

impl PskBaud {
    pub const ALL: [Self; 4] = [Self::Psk31, Self::Psk63, Self::Psk125, Self::Psk250];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Psk31 => "PSK31",
            Self::Psk63 => "PSK63",
            Self::Psk125 => "PSK125",
            Self::Psk250 => "PSK250",
        }
    }

    #[must_use]
    pub fn rate(self) -> f64 {
        match self {
            Self::Psk31 => 31.25,
            Self::Psk63 => 62.5,
            Self::Psk125 => 125.0,
            Self::Psk250 => 250.0,
        }
    }
}

/// BPSK sends one Varicode bit a symbol; QPSK sends each through a rate 1/2 code, a dibit a
/// symbol, so the receiver repairs errors at the same rate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PskModulation {
    #[default]
    Bpsk,
    Qpsk,
}

impl PskModulation {
    pub const ALL: [Self; 2] = [Self::Bpsk, Self::Qpsk];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Bpsk => "BPSK",
            Self::Qpsk => "QPSK",
        }
    }
}

/// `invert` flips BPSK bits and reads QPSK as sent on the lower sideband.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PskParams {
    #[serde(default)]
    pub baud: PskBaud,
    #[serde(default)]
    pub modulation: PskModulation,
    #[serde(default)]
    pub invert: bool,
}

named!(PskBaud, PskModulation);

/// The mode's on-air name, as PSK31 or QPSK31.
#[must_use]
pub fn mode_label(baud: PskBaud, modulation: PskModulation) -> String {
    match modulation {
        PskModulation::Bpsk => baud.label().to_owned(),
        PskModulation::Qpsk => format!("Q{}", baud.label()),
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PskText {
    pub baud: PskBaud,
    #[serde(default)]
    pub modulation: PskModulation,
    pub text: String,
}

impl EventPayload for PskText {
    fn present(&self, _kind: &EventKind) -> Presentation {
        text_pane(
            &self.text,
            fields(&[(
                "mode",
                "Mode",
                text_of(mode_label(self.baud, self.modulation)),
            )]),
        )
    }
}

pub(crate) fn psk_kind() -> KindSpec {
    KindSpec::of::<PskText>("PSK", "PSK", Hue::Muted)
        .caps(&[Capability::Log, Capability::Text])
        .tentative()
        .build()
}

impl EventContract for PskText {
    const KIND: EventKind = EventKind::named("psk");
}

impl sdrmm_wire::DecoderSettings for PskParams {
    const TYPE_ID: &'static str = "psk";
}

#[cfg(test)]
mod model_tests {
    use sdrmm_wire::present::FieldValue;

    use super::*;

    fn field<'a>(view: &'a Presentation, label: &str) -> Option<&'a FieldValue> {
        view.fields
            .iter()
            .find(|field| field.label == label)
            .map(|field| &field.value)
    }

    #[test]
    fn psk_adds_its_mode() {
        let psk = PskText {
            baud: PskBaud::Psk63,
            modulation: PskModulation::Bpsk,
            text: "CQ".to_owned(),
        }
        .present(&PskText::KIND);
        assert_eq!(field(&psk, "Mode"), text_of("PSK63").as_ref());
        assert_eq!(psk.text.as_deref(), Some("CQ"));
        let qpsk = PskText {
            baud: PskBaud::Psk31,
            modulation: PskModulation::Qpsk,
            text: "CQ".to_owned(),
        }
        .present(&PskText::KIND);
        assert_eq!(field(&qpsk, "Mode"), text_of("QPSK31").as_ref());
    }
}
