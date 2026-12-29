//! The encryption settings voice and texts share.

use std::{
    hash::{BuildHasher, RandomState},
    sync::Arc,
};

use sdrmm_wire::{Control, NumberSpec, SettingChoice as _, SettingField, labelled};
use serde::{Deserialize, Serialize};

use crate::dmr::privacy::{
    CipherKey, parse_basic_key,
    scrambler::{DmrScrambler, Scrambler},
};

const MAX_KEY_DIGITS: usize = 64;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DmrPrivacy {
    #[default]
    Off,
    Basic,
    Enhanced,
    Scrambler,
}

labelled! {
    DmrPrivacy {
        Off => "Off",
        Basic => "Basic": "Motorola Basic Privacy, key 1 to 255",
        Enhanced => "Enhanced": "ARC4 (10 hex digits), DES (16), AES-128 (32) or AES-256 (64)",
        Scrambler => "Other brand": "Anytone, Baofeng, Hytera, TYT and others. Voice only.",
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Secrecy {
    pub privacy: DmrPrivacy,
    pub key_id: u8,
    pub scrambler: DmrScrambler,
    pub key: String,
}

impl Default for Secrecy {
    fn default() -> Self {
        Self {
            privacy: DmrPrivacy::default(),
            key_id: 1,
            scrambler: DmrScrambler::default(),
            key: String::new(),
        }
    }
}

/// A key ready to hide something with.
pub(super) enum Secret {
    None,
    Basic(u16),
    Keyed(u8, Box<CipherKey>),
    Scrambled(Arc<Scrambler>),
}

impl Secrecy {
    pub(super) fn secret(&self) -> Result<Secret, String> {
        let key = self.key.trim();
        match self.privacy {
            DmrPrivacy::Off => Ok(Secret::None),
            DmrPrivacy::Basic => parse_basic_key(key)
                .map(Secret::Basic)
                .ok_or_else(|| "a Basic key is 1 to 255, or 4 hex digits".to_owned()),
            DmrPrivacy::Enhanced => CipherKey::parse(key)
                .map(|key| Secret::Keyed(self.key_id, Box::new(key)))
                .ok_or_else(|| "an Enhanced key is 10, 16, 32 or 64 hex digits".to_owned()),
            DmrPrivacy::Scrambler => Scrambler::new(self.scrambler, key)?
                .map(|scrambler| Secret::Scrambled(Arc::new(scrambler)))
                .ok_or_else(|| "choose a scrambler and enter its key".to_owned()),
        }
    }

    /// Only voice has the ciphers of other brands.
    pub(super) fn text_secret(&self) -> Result<Secret, String> {
        match self.privacy {
            DmrPrivacy::Scrambler => Err("texts take Basic or Enhanced privacy".to_owned()),
            _ => self.secret(),
        }
    }

    pub(super) fn text_form() -> impl Iterator<Item = SettingField> {
        Self::form()
            .into_iter()
            .filter(|field| field.key != "scrambler")
            .map(|mut field| {
                if let Control::Choice { options } = &mut field.control {
                    options.retain(|option| option.value != "scrambler");
                }
                field
            })
    }

    pub(super) fn form() -> [SettingField; 4] {
        [
            SettingField::new("privacy", "Privacy", Control::choice::<DmrPrivacy>())
                .title("Encryption. Not allowed on amateur bands."),
            SettingField::new("key_id", "Key ID", NumberSpec::new(0.0, 255.0, 1.0))
                .when("privacy", [DmrPrivacy::Enhanced]),
            SettingField::new("scrambler", "Scrambler", Control::choice::<DmrScrambler>())
                .when("privacy", [DmrPrivacy::Scrambler]),
            SettingField::new(
                "key",
                "Key",
                Control::bounded_text("1 to 255, or hex digits", MAX_KEY_DIGITS, true),
            )
            .title("Basic 1 to 255 or 4 hex digits, ARC4 10, DES 16, AES 32 or 64")
            .when(
                "privacy",
                DmrPrivacy::all()
                    .iter()
                    .filter(|privacy| **privacy != DmrPrivacy::Off),
            ),
        ]
    }
}

/// Message indicators that do not repeat and cannot be guessed.
#[derive(Default)]
pub(super) struct Indicators {
    entropy: RandomState,
    drawn: u64,
}

impl Indicators {
    pub(super) fn draw(&mut self) -> u32 {
        self.drawn += 1;
        (self.entropy.hash_one(self.drawn) as u32).max(1)
    }
}
