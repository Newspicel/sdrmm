mod channel;
mod frontend;
mod model;
pub mod nextgen;
pub mod vsb;

#[cfg(test)]
pub(crate) mod fixture;

pub use channel::{AtscChannel, channel_filter, occupied_band};
pub use model::*;
use sdrmm_decoder::registry::Native;
use sdrmm_wire::{Control, KindSpec, NumberSpec, SettingField};

pub(crate) fn atsc_decoder() -> Native<AtscParams> {
    Native::new::<AtscChannel>(|_: &AtscParams| occupied_band())
        .filter(|_| Ok(channel_filter()))
        .input_rate(|p| p.sample_rate_hz())
        .audio_channels(|_| 2)
        .form(atsc_form)
        .kinds(atsc_kinds)
}

pub(crate) fn atsc_form() -> Vec<SettingField> {
    vec![
        SettingField::new("standard", "Standard", Control::choice::<AtscStandard>())
            .title("ATSC 1.0 (8VSB) or ATSC 3.0 (OFDM)"),
        SettingField::new(
            "plp",
            "PLP",
            NumberSpec::new(0.0, 63.0, 1.0).optional("auto"),
        )
        .title("PLP ID, empty for the first PLP carrying a stream")
        .when("standard", [AtscStandard::Atsc3]),
        sdrmm_decoder::broadcast::service_field("program", f64::from(u16::MAX)),
    ]
}

fn atsc_kinds() -> Vec<KindSpec> {
    vec![sdrmm_decoder::broadcast::broadcast_kind()]
}
