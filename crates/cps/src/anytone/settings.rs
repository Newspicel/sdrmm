mod aprs;
mod channel;
mod lists;
mod main;
mod nxdn;
mod services;
mod signals;

use crate::settings::Settings;

/// Everything the AT-D890UV keeps besides its channels, zones, contacts, lists and keys.
pub static SETTINGS: Settings = Settings {
    sections: &[
        main::STATE,
        main::DISPLAY,
        main::KEYS,
        main::SOUND,
        main::POWER,
        main::FM,
        main::DMR,
        nxdn::NXDN_SETTINGS,
        main::REPEATER,
        channel::VFO_SETTINGS,
        lists::RADIO,
        lists::TEXTS,
        main::GPS,
        services::SATELLITE_SETTINGS,
        aprs::APRS_SETTINGS,
        main::BLUETOOTH,
        signals::DTMF_SETTINGS,
        signals::TONES,
        signals::ALARM,
    ],
    channel: channel::CHANNEL,
    contact: lists::CONTACT,
};
