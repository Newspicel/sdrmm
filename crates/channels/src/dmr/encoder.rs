//! The DMR encoders: AMBE+2 voice from an audio wire, and text and signalling from messages.

use num_complex::Complex;
use sdrmm_decoder::encoder::{EncoderError, land_mobile_mask};
use sdrmm_wire::{Control, EmissionMask, NumberSpec, SettingField, labelled};
use serde::{Deserialize, Serialize};

mod data;
mod keyer;
mod secret;
mod text;
mod voice;

pub(crate) use data::dmr_data_encoder;
use keyer::Framing;
pub(crate) use voice::dmr_encoder;

type Sample = Complex<f32>;

/// The highest address one radio may have; those above it are reserved.
const MAX_RADIO_ID: u32 = 16_776_415;
const MAX_ADDRESS: u32 = 0xFF_FFFF;
const DEFAULT_TALKGROUP: u32 = 9;

/// Who the transmitter passes for on the air.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DmrMode {
    #[default]
    Simplex,
    DualSlot,
    Repeater,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DmrTxSlot {
    #[default]
    One,
    Two,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DmrCallType {
    #[default]
    Group,
    Private,
    All,
}

labelled! {
    DmrMode {
        Simplex => "Simplex": "Straight to other radios",
        DualSlot => "Dual slot": "Straight to other radios, two calls on one frequency",
        Repeater => "Repeater": "As a repeater's output, heard by radios on its channel",
    }
    DmrTxSlot { One => "TS1", Two => "TS2" }
    DmrCallType { Group => "Group", Private => "Private", All => "All" }
}

impl DmrTxSlot {
    const fn number(self) -> u8 {
        match self {
            Self::One => 1,
            Self::Two => 2,
        }
    }
}

/// What both encoders need to know about the station they send as.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Station {
    pub mode: DmrMode,
    pub slot: DmrTxSlot,
    pub color_code: u8,
    pub my_id: u32,
}

impl Default for Station {
    fn default() -> Self {
        Self {
            mode: DmrMode::default(),
            slot: DmrTxSlot::default(),
            color_code: 1,
            my_id: 0,
        }
    }
}

impl Station {
    const fn framing(&self) -> Framing {
        match self.mode {
            DmrMode::Simplex => Framing::Simplex,
            DmrMode::DualSlot => Framing::DualSlot(self.slot.number()),
            DmrMode::Repeater => Framing::Repeater(self.slot.number()),
        }
    }

    /// Why this station may not send, if it may not.
    fn refusal(&self) -> Option<String> {
        (self.my_id == 0).then(|| "My ID is not set".to_owned())
    }

    fn form() -> Vec<SettingField> {
        vec![
            SettingField::new("mode", "Mode", Control::choice::<DmrMode>()),
            SettingField::new("slot", "Slot", Control::choice::<DmrTxSlot>())
                .title("TDMA time slot to send on")
                .when("mode", [DmrMode::DualSlot, DmrMode::Repeater]),
            SettingField::new("color_code", "Color code", NumberSpec::new(0.0, 15.0, 1.0)),
            SettingField::new("my_id", "My ID", address(MAX_RADIO_ID))
                .title("Your DMR ID. Nothing is sent without one."),
        ]
    }
}

fn address(max: u32) -> NumberSpec {
    NumberSpec::new(0.0, f64::from(max), 1.0)
}

fn to_field() -> SettingField {
    SettingField::new("to", "To", address(MAX_ADDRESS)).title("Talkgroup or radio ID")
}

/// Whether a call of this type goes to a group, and the address it goes to.
fn addressed(call: DmrCallType, to: u32) -> Result<(bool, u32), String> {
    match call {
        DmrCallType::All => Ok((true, MAX_ADDRESS)),
        _ if to == 0 => Err("To is not set".to_owned()),
        DmrCallType::Group => Ok((true, to)),
        DmrCallType::Private => Ok((false, to)),
    }
}

fn refused(type_id: &str, refusal: Option<&String>) -> Result<(), EncoderError> {
    refusal.map_or(Ok(()), |reason| {
        Err(EncoderError::settings(type_id, reason.as_str()))
    })
}

fn mask() -> EmissionMask {
    land_mobile_mask(super::BANDWIDTH_HZ)
}

#[cfg(test)]
mod tests;
