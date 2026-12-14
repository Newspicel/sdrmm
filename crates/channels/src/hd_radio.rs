//! HD Radio (NRSC-5): hybrid and extended hybrid FM, and AM's hybrid and all-digital modes;
//! their PIDS station information and the P1 to P4 audio transport with its HDC packets.

use sdrmm_decoder::registry::Native;
use sdrmm_wire::{
    Control, FilterSpec, HzRange, IdentSignal, KindSpec, Modulation, SettingField, SignalSignature,
};

mod acquire;
mod am;
mod channel;
mod decode;
mod frame;
mod front;
mod id3;
mod kept;
mod layout;
mod model;
mod playout;
mod receiver;
mod sis;
mod sync;

pub use channel::HdRadioChannel;
pub use model::{HdBand, HdRadioParams};

/// The outermost primary subcarrier, 546 spacings from the centre.
const OCCUPIED_HZ: f64 = 546.0 * layout::SPACING_HZ;
const FILTER_TAPS: usize = 127;
const FILTER_EDGE_HZ: f64 = 210_000.0;
const FM_BAND: &[HzRange] = &[HzRange::mhz(87.5, 108.0)];
/// The outermost AM subcarrier, 81 spacings from the carrier.
const AM_OCCUPIED_HZ: f64 = am::layout::EDGE as f64 * am::layout::SPACING_HZ;
const AM_FILTER_EDGE_HZ: f64 = 15_500.0;
const AM_BAND: &[HzRange] = &[HzRange::mhz(0.52, 1.71)];
/// Below this an identified signal is an AM station.
const AM_TOP_HZ: f64 = 30.0e6;

const fn occupied_band(band: HdBand) -> (f64, f64) {
    match band {
        HdBand::Fm => (-OCCUPIED_HZ, OCCUPIED_HZ),
        HdBand::Am => (-AM_OCCUPIED_HZ, AM_OCCUPIED_HZ),
    }
}

pub(crate) const fn input_rate(band: HdBand) -> f64 {
    match band {
        HdBand::Fm => layout::INPUT_RATE_HZ,
        HdBand::Am => am::layout::INPUT_RATE_HZ,
    }
}

const fn channel_filter(band: HdBand) -> FilterSpec {
    match band {
        HdBand::Fm => FilterSpec::lowpass(FILTER_TAPS, FILTER_EDGE_HZ),
        HdBand::Am => FilterSpec::lowpass(FILTER_TAPS, AM_FILTER_EDGE_HZ),
    }
}

/// Takes the band from where the signal sits.
fn hd_radio_tune(signal: &IdentSignal, p: &mut HdRadioParams) -> f64 {
    p.band = if signal.frequency_hz < AM_TOP_HZ {
        HdBand::Am
    } else {
        HdBand::Fm
    };
    0.0
}

fn hd_radio_signatures() -> Vec<SignalSignature> {
    vec![
        SignalSignature::new(
            "HD Radio",
            &[Modulation::Ofdm],
            HzRange::new(130_000.0, 420_000.0),
            "OFDM sidebands either side of an FM station, 2.75 ms useful symbol",
        )
        .symbol_length(HzRange::about(1.0e6 / layout::SPACING_HZ, 0.03))
        .on(FM_BAND),
        SignalSignature::new(
            "HD Radio AM",
            &[Modulation::Ofdm],
            HzRange::new(14_000.0, 32_000.0),
            "OFDM either side of an AM carrier, 5.5 ms useful symbol",
        )
        .symbol_length(HzRange::about(1.0e6 / am::layout::SPACING_HZ, 0.03))
        .on(AM_BAND),
    ]
}

pub(crate) fn hd_radio_decoder() -> Native<HdRadioParams> {
    Native::new::<HdRadioChannel>(|p: &HdRadioParams| occupied_band(p.band))
        .filter(|p| Ok(channel_filter(p.band)))
        .input_rate(|p| input_rate(p.band))
        .audio_channels(|_| 2)
        .home(98_100_000.0)
        .signatures(hd_radio_signatures)
        .tune(hd_radio_tune)
        .form(hd_radio_form)
        .kinds(hd_radio_kinds)
}

fn hd_radio_form() -> Vec<SettingField> {
    vec![
        SettingField::new("band", "Band", Control::choice::<HdBand>()),
        sdrmm_decoder::broadcast::service_field("service", 7.0),
    ]
}

fn hd_radio_kinds() -> Vec<KindSpec> {
    vec![sdrmm_decoder::broadcast::broadcast_kind()]
}

#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod transmit;
