use sdrmm_decoder::registry::Native;
use sdrmm_wire::FilterSpec;
use sdrmm_wire::{Control, KindSpec, SettingField};
mod model;
#[cfg(any(test, feature = "synth"))]
pub mod synth;
pub use model::*;
pub(crate) mod ble;
mod dji;
pub(crate) mod ocusync;
pub(crate) mod odid;
mod tracker;
pub(crate) mod wifi;

use std::sync::LazyLock;

use num_complex::Complex;
use sdrmm_modem::wifi::{Grids, Receiver as Wifi, channel::channel_at};
use sdrmm_wire::{ChannelDescriptor, ChannelSettings, DecoderFamily, EventKind};

use self::tracker::Tracker;
use sdrmm_decoder::{Channel, ChannelCtx, ChannelError, ChannelOutputs, NativeChannel, check_rate};
use sdrmm_modem::ble as bluetooth;
use sdrmm_modem::cpm::Mapping;
use sdrmm_modem::ocusync::Receiver as OcuSync;

static DESCRIPTOR: LazyLock<ChannelDescriptor> = LazyLock::new(|| ChannelDescriptor {
    type_id: "remote_id".to_owned(),
    name: "Drone Remote ID".to_owned(),
    summary: "Drone ID and position over Bluetooth, Wi-Fi and OcuSync".to_owned(),
    family: DecoderFamily::AVIATION,
    verification: sdrmm_wire::Verification::ReferenceFixture,
    bandwidth_hz: RemoteIdLink::default().bandwidth_hz(),
    input_rate_hz: RemoteIdLink::default().input_rate_hz(),
    has_audio: false,
    emits: vec![EventKind::named("remote_id")],
    ..ChannelDescriptor::default()
});

fn params(settings: &ChannelSettings) -> Result<RemoteIdParams, ChannelError> {
    sdrmm_decoder::settings_of::<RemoteIdParams>(settings)
}

pub(crate) fn input_rate(params: &RemoteIdParams) -> f64 {
    params.link.input_rate_hz()
}

const CHANNEL_TAPS: usize = 129;
const MAX_KEY_TEXT: usize = 100;

pub(crate) fn occupied_band(params: &RemoteIdParams) -> (f64, f64) {
    let half = params.link.bandwidth_hz() / 2.0;
    (-half, half)
}

pub(crate) fn channel_filter(params: &RemoteIdParams) -> FilterSpec {
    match params.link {
        RemoteIdLink::Bluetooth => {
            FilterSpec::lowpass(CHANNEL_TAPS, bluetooth::CHANNEL_HALF_PASSBAND_HZ)
        }
        RemoteIdLink::BluetoothBand | RemoteIdLink::Wifi | RemoteIdLink::OcuSync => {
            FilterSpec::Passthrough
        }
    }
}

enum Front {
    Bluetooth(bluetooth::Front),
    Wifi(Box<Wifi>),
    OcuSync(Box<OcuSync>),
}

fn invalid(error: impl std::fmt::Display) -> ChannelError {
    ChannelError::InvalidSettings(error.to_string())
}

impl Front {
    fn new(link: RemoteIdLink, frequency_hz: f64) -> Result<Self, ChannelError> {
        Ok(match link {
            RemoteIdLink::Bluetooth => {
                Self::Bluetooth(bluetooth::Front::channel(frequency_hz).map_err(invalid)?)
            }
            RemoteIdLink::BluetoothBand => {
                Self::Bluetooth(bluetooth::Front::band(frequency_hz).map_err(invalid)?)
            }
            RemoteIdLink::Wifi => Self::Wifi(Box::new(Wifi::new().map_err(invalid)?)),
            RemoteIdLink::OcuSync => Self::OcuSync(Box::new(OcuSync::new())),
        })
    }

    /// Holds room for blocks of up to `block` samples, so the first one grows nothing.
    fn holding(self, block: usize) -> Self {
        match self {
            Self::Bluetooth(front) => Self::Bluetooth(front.holding(block)),
            Self::Wifi(wifi) => Self::Wifi(Box::new(wifi.holding(block))),
            Self::OcuSync(ocusync) => Self::OcuSync(Box::new(ocusync.holding(block))),
        }
    }

    fn rejected(&self) -> u32 {
        match self {
            Self::Bluetooth(front) => front.rejected(),
            Self::Wifi(wifi) => wifi.rejected(),
            Self::OcuSync(ocusync) => ocusync.rejected(),
        }
    }
}

pub struct RemoteIdChannel {
    link: RemoteIdLink,
    frequency_hz: f64,
    front: Front,
    block: usize,
    tracker: Tracker,
    keys: ocusync::Keys,
    mapping: Mapping,
    grids: Grids,
}

impl NativeChannel for RemoteIdChannel {
    fn descriptor() -> &'static ChannelDescriptor {
        &DESCRIPTOR
    }
    fn new(ctx: ChannelCtx, settings: ChannelSettings) -> Result<Self, ChannelError> {
        let params = params(&settings)?;
        check_rate(ctx, &DESCRIPTOR, input_rate(&params))?;
        let mut keys = ocusync::Keys::default();
        keys.set(&params.keys)
            .map_err(ChannelError::InvalidSettings)?;
        Ok(Self {
            link: params.link,
            frequency_hz: settings.frequency_hz,
            front: Front::new(params.link, settings.frequency_hz)?.holding(ctx.largest_block),
            block: ctx.largest_block,
            tracker: Tracker::default(),
            keys,
            mapping: Mapping::natural(2),
            grids: Grids::new().map_err(invalid)?,
        })
    }
}

impl Channel for RemoteIdChannel {
    fn apply(
        &mut self,
        settings: ChannelSettings,
        _out: &mut ChannelOutputs,
    ) -> Result<(), ChannelError> {
        let params = params(&settings)?;
        if params.link.input_rate_hz() != self.link.input_rate_hz() {
            return Err(ChannelError::InvalidSettings(
                "this Remote ID link changes the input rate; rebuild the channel".to_owned(),
            ));
        }
        self.keys
            .set(&params.keys)
            .map_err(ChannelError::InvalidSettings)?;
        if params.link != self.link || settings.frequency_hz != self.frequency_hz {
            self.front = Front::new(params.link, settings.frequency_hz)?.holding(self.block);
            self.link = params.link;
            self.frequency_hz = settings.frequency_hz;
        }
        Ok(())
    }

    fn process(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs) {
        let failed = self.front.rejected();
        match &mut self.front {
            Front::Bluetooth(front) => front.process(
                iq,
                &mut ble::Events {
                    tracker: &mut self.tracker,
                    out: &mut out.events,
                    tap: &mut out.symbols,
                    mapping: &self.mapping,
                },
            ),
            Front::Wifi(receiver) => receiver.process(
                iq,
                &mut wifi::Events {
                    tracker: &mut self.tracker,
                    out: &mut out.events,
                    channel: channel_at(self.frequency_hz).map(|channel| channel.number),
                    tap: &mut out.symbols,
                    grids: &self.grids,
                },
            ),
            Front::OcuSync(receiver) => receiver.process(
                iq,
                &mut ocusync::Events {
                    tracker: &mut self.tracker,
                    out: &mut out.events,
                    keys: &mut self.keys,
                    frequency_hz: self.frequency_hz,
                    tap: &mut out.symbols,
                    grids: &self.grids,
                },
            ),
        }
        out.reject_growth(failed, self.front.rejected());
        out.book(&mut self.tracker.lost);
    }
}

pub(crate) fn remote_id_decoder() -> Native<RemoteIdParams> {
    let decoder = Native::new::<RemoteIdChannel>(occupied_band)
        .filter(|p| Ok(channel_filter(p)))
        .input_rate(input_rate)
        .home(2_426_000_000.0)
        .form(remote_id_form)
        .kinds(remote_id_kinds);
    cfg_select! {
        any(test, feature = "synth") => decoder.synth(synth::SIGNALS),
        _ => decoder,
    }
}

pub(crate) fn remote_id_form() -> Vec<SettingField> {
    vec![
        SettingField::new("link", "Link", Control::choice::<RemoteIdLink>())
            .title("Radio link to listen on"),
        SettingField::new(
            "keys",
            "Keys",
            Control::list(
                vec![SettingField::new(
                    "key",
                    "Key",
                    Control::bounded_text("Session or SM2 key hex", MAX_KEY_TEXT, true),
                )],
                "none",
            ),
        )
        .title("Keys for encrypted DroneID: 32 hex digits for a session, 64 for an SM2 private key")
        .when("link", [RemoteIdLink::OcuSync])
        .quiet(Vec::<DroneIdKey>::new()),
    ]
}

fn remote_id_kinds() -> Vec<KindSpec> {
    vec![crate::remote_id::remote_id_kind()]
}

#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
mod tests;
