use sdrmm_decoder::registry::Native;
use sdrmm_wire::FilterSpec;
use sdrmm_wire::{Control, KindSpec, NumberSpec, SettingField};
mod model;
#[cfg(any(test, feature = "synth"))]
pub mod synth;
pub use model::*;
mod demod;
pub(crate) mod dfm;
pub(crate) mod fields;
mod forecast;
pub(crate) mod imet;
pub(crate) mod m10;
pub(crate) mod m20;
pub(crate) mod meteomodem;
pub(crate) mod rs41;
pub(crate) fn radiosonde_decoder() -> Native<RadiosondeParams> {
    let decoder = Native::new::<RadiosondeChannel>(|_| occupied_band())
        .filter(|_| Ok(channel_filter()))
        .form(radiosonde_form)
        .kinds(radiosonde_kinds);
    cfg_select! {
        any(test, feature = "synth") => decoder.synth(synth::SIGNALS),
        _ => decoder,
    }
}

pub(crate) fn radiosonde_form() -> Vec<SettingField> {
    vec![
        SettingField::new(
            "sonde",
            "Sonde",
            Control::optional_choice::<SondeType>("Auto"),
        )
        .title("Sonde type")
        .quiet(None::<SondeType>),
        SettingField::new(
            "burst_m",
            "Burst",
            NumberSpec::new(5_000.0, 45_000.0, 500.0).unit("m"),
        )
        .title("Burst altitude assumed while a sonde climbs")
        .fallback(DEFAULT_SONDE_BURST_M),
        SettingField::new(
            "ground_m",
            "Ground",
            NumberSpec::new(-500.0, 6_000.0, 10.0).unit("m"),
        )
        .title("Ground altitude where sondes land")
        .fallback(0),
    ]
}

fn radiosonde_kinds() -> Vec<KindSpec> {
    vec![crate::radiosonde::radiosonde_kind()]
}

#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
mod tests;

use std::sync::LazyLock;

use num_complex::Complex;
use sdrmm_wire::{ChannelDescriptor, ChannelSettings, DecoderEvent, DecoderFamily, EventKind};

use demod::{CHUNK, FrontEnd};
use dfm::Dfm;
use forecast::Flights;
use imet::Imet;
use meteomodem::{Accept, Meteomodem};
use rs41::Rs41;
use sdrmm_decoder::{
    Channel, ChannelCtx, ChannelError, ChannelOutputs, NativeChannel, check_input_rate,
};
use sdrmm_modem::cpm::Mapping;

pub(crate) const INPUT_RATE_HZ: f64 = demod::RATE;
const FILTER_TAPS: usize = 127;

static DESCRIPTOR: LazyLock<ChannelDescriptor> = LazyLock::new(|| ChannelDescriptor {
    type_id: "radiosonde".to_owned(),
    name: "Radiosonde".to_owned(),
    summary: "Weather balloon telemetry".to_owned(),
    family: DecoderFamily::WEATHER,
    verification: sdrmm_wire::Verification::OwnModulator,
    bandwidth_hz: 20_000.0,
    input_rate_hz: INPUT_RATE_HZ,
    has_audio: false,
    has_video: false,
    emits: vec![EventKind::named("radiosonde")],
    ..ChannelDescriptor::default()
});

pub(crate) fn occupied_band() -> (f64, f64) {
    let half = DESCRIPTOR.bandwidth_hz / 2.0;
    (-half, half)
}

pub(crate) fn channel_filter() -> FilterSpec {
    let (_, half) = occupied_band();
    FilterSpec::lowpass(FILTER_TAPS, half)
}

fn params(settings: &ChannelSettings) -> Result<RadiosondeParams, ChannelError> {
    sdrmm_decoder::settings_of::<RadiosondeParams>(settings)
}

/// No sonde frames faster than this, an M20 the closest.
const MOST_FRAMES_PER_S: f64 = 20.0;
const DECODERS: usize = 4;

/// The most frames one block can end, over every decoder.
fn most_frames(ctx: ChannelCtx) -> usize {
    let block_s = ctx.largest_block as f64 / ctx.input_rate;
    DECODERS * (1 + (block_s * MOST_FRAMES_PER_S).ceil() as usize)
}

fn runs(params: &RadiosondeParams, sonde: SondeType) -> bool {
    params.sonde.is_none_or(|fixed| fixed == sonde)
}

fn accept(params: &RadiosondeParams) -> Accept {
    Accept {
        m10: runs(params, SondeType::M10),
        m20: runs(params, SondeType::M20),
    }
}

pub struct RadiosondeChannel {
    params: RadiosondeParams,
    front: FrontEnd,
    rs41: Rs41,
    dfm: Dfm,
    meteomodem: Meteomodem,
    imet: Imet,
    flights: Flights,
    frames: Vec<RadiosondeFrame>,
    heard: Option<SondeType>,
    binary: Mapping,
}

impl NativeChannel for RadiosondeChannel {
    fn descriptor() -> &'static ChannelDescriptor {
        &DESCRIPTOR
    }
    fn new(ctx: ChannelCtx, settings: ChannelSettings) -> Result<Self, ChannelError> {
        check_input_rate(ctx, &DESCRIPTOR)?;
        let params = params(&settings)?;
        Ok(Self {
            params,
            front: FrontEnd::new(),
            rs41: Rs41::new(),
            dfm: Dfm::new(),
            meteomodem: Meteomodem::new(accept(&params)),
            imet: Imet::new(),
            flights: Flights::default(),
            frames: Vec::with_capacity(most_frames(ctx)),
            heard: None,
            binary: Mapping::natural(2),
        })
    }
}

impl RadiosondeChannel {
    /// The sonde a scope shows: the one set, else the last one heard.
    fn watched(&self) -> SondeType {
        self.params.sonde.or(self.heard).unwrap_or(SondeType::Rs41)
    }

    fn record(&mut self, watched: Option<SondeType>) {
        let on = |sondes: &[SondeType]| watched.is_some_and(|sonde| sondes.contains(&sonde));
        self.rs41.recorder.start(on(&[SondeType::Rs41]));
        self.dfm.recorder.start(on(&[SondeType::Dfm]));
        self.meteomodem
            .recorder
            .start(on(&[SondeType::M10, SondeType::M20]));
        self.imet.recorder.start(on(&[SondeType::Imet4]));
    }

    fn tap(&self, sonde: SondeType, out: &mut ChannelOutputs) {
        let (symbols, baud) = match sonde {
            SondeType::Rs41 => (self.rs41.recorder.symbols(), rs41::BAUD),
            SondeType::Dfm => (self.dfm.recorder.symbols(), dfm::BAUD),
            SondeType::M10 | SondeType::M20 => {
                (self.meteomodem.recorder.symbols(), meteomodem::BAUD)
            }
            SondeType::Imet4 => (self.imet.recorder.symbols(), imet::BAUD),
        };
        out.symbols.levels(
            symbols,
            &[],
            &self.binary,
            baud,
            self.front.frequency_error_hz(),
        );
    }
}

impl Channel for RadiosondeChannel {
    fn apply(
        &mut self,
        settings: ChannelSettings,
        _out: &mut ChannelOutputs,
    ) -> Result<(), ChannelError> {
        self.params = params(&settings)?;
        self.meteomodem.set_accept(accept(&self.params));
        Ok(())
    }

    fn process(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs) {
        let meteomodem = runs(&self.params, SondeType::M10) || runs(&self.params, SondeType::M20);
        let watched = out.symbols.wanted().then(|| self.watched());
        self.record(watched);
        for chunk in iq.chunks(CHUNK) {
            let audio = self.front.demodulate(chunk);
            if runs(&self.params, SondeType::Rs41) {
                self.rs41.push(audio, &mut self.frames, out.losses_mut());
            }
            if runs(&self.params, SondeType::Dfm) {
                self.dfm.push(audio, &mut self.frames, out.losses_mut());
            }
            if meteomodem {
                self.meteomodem
                    .push(audio, &mut self.frames, out.losses_mut());
            }
            if runs(&self.params, SondeType::Imet4) {
                self.imet.push(audio, &mut self.frames, out.losses_mut());
            }
        }
        for mut frame in self.frames.drain(..) {
            self.heard = Some(frame.sonde);
            self.flights.observe(&mut frame, &self.params);
            out.events.push(DecoderEvent::of(&frame));
        }
        if let Some(sonde) = watched {
            self.tap(sonde, out);
        }
    }
}
