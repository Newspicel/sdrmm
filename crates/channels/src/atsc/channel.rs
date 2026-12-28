use std::sync::LazyLock;

use num_complex::Complex;
use sdrmm_decoder::broadcast::{BroadcastStatus, LossLedger, publish_status};
use sdrmm_decoder::{Channel, ChannelCtx, ChannelError, ChannelOutputs, NativeChannel, check_rate};
use sdrmm_media::ProgramPlayer;
use sdrmm_modem::dvb::PACKET;
use sdrmm_wire::{
    BroadcastData, ChannelDescriptor, ChannelSettings, ClickProfile, DecoderEvent, DecoderFamily,
    EventContract, EventKind, FilterSpec,
};

use super::frontend::Frontend;
use super::model::{AtscParams, CHANNEL_HZ, VSB_RATE};

const TAPS_PER_SECOND: f64 = 10.0;
const REPORTS_PER_SECOND: f64 = 4.0;
/// The `EtherType` the IP data path reads a packet as.
const IPV4: u16 = 0x0800;

static DESCRIPTOR: LazyLock<ChannelDescriptor> = LazyLock::new(|| ChannelDescriptor {
    type_id: "atsc".to_owned(),
    name: "ATSC".to_owned(),
    summary: "ATSC 1.0 and 3.0 digital TV".to_owned(),
    family: DecoderFamily::BROADCAST,
    verification: sdrmm_wire::Verification::OnAir,
    bandwidth_hz: CHANNEL_HZ,
    input_rate_hz: VSB_RATE,
    has_audio: true,
    has_video: true,
    emits: vec![EventKind::BROADCAST_DATA, BroadcastStatus::KIND],
    click: ClickProfile::Vocoder,
    ..ChannelDescriptor::default()
});

#[must_use]
pub fn occupied_band() -> (f64, f64) {
    (-CHANNEL_HZ / 2.0, CHANNEL_HZ / 2.0)
}

#[must_use]
pub fn channel_filter() -> FilterSpec {
    FilterSpec::lowpass(127, CHANNEL_HZ / 2.0)
}

fn params(settings: &ChannelSettings) -> Result<AtscParams, ChannelError> {
    settings
        .params
        .parse()
        .map_err(ChannelError::InvalidSettings)
}

pub struct AtscChannel {
    params: AtscParams,
    beside: bool,
    receiver: Frontend,
    packets: Vec<[u8; PACKET]>,
    player: ProgramPlayer,
    report_samples: usize,
    tap_samples: usize,
    was_locked: bool,
    ledger: LossLedger,
    datagrams: u64,
}

impl AtscChannel {
    /// Starts receiving afresh under settings that change what is on the air.
    fn restart(&mut self) {
        self.receiver.restart();
        self.player.reset();
        self.report_samples = 0;
        self.tap_samples = 0;
        self.was_locked = false;
    }

    /// Shows one symbol's worth of equalized cells ten times a second.
    fn tap_symbols(&mut self, samples: usize, out: &mut ChannelOutputs) {
        if !out.symbols.wanted() {
            return;
        }
        let rate = self.params.sample_rate_hz();
        self.receiver.tap(&mut out.symbols, rate);
        if self.tap_samples == 0 {
            self.receiver.request_tap();
        }
        self.tap_samples += samples;
        if self.tap_samples as f64 >= rate / TAPS_PER_SECOND {
            self.tap_samples = 0;
        }
    }

    /// Hands on the IPv4 packets received as data events, for the IP data path.
    fn hand_on_datagrams(&mut self, out: &mut ChannelOutputs) {
        let datagrams = &mut self.datagrams;
        self.receiver.drain_datagrams(|plp, packet| {
            *datagrams += 1;
            out.events.push(DecoderEvent::of(&BroadcastData {
                protocol: Some(IPV4),
                label: Vec::new(),
                service_id: plp.map(u32::from),
                name: format!("ALP-{datagrams}.bin"),
                media_type: "application/octet-stream".to_owned(),
                bytes: packet.to_vec(),
            }));
        });
    }

    fn report(&mut self, out: &mut ChannelOutputs) {
        let mut status = self.receiver.status(self.params.sample_rate_hz());
        self.player.describe(&mut status);
        publish_status(out, &status, "program", &mut self.ledger);
    }
}

impl NativeChannel for AtscChannel {
    fn descriptor() -> &'static ChannelDescriptor {
        &DESCRIPTOR
    }

    fn new(ctx: ChannelCtx, settings: ChannelSettings) -> Result<Self, ChannelError> {
        let params = params(&settings)?;
        check_rate(ctx, &DESCRIPTOR, params.sample_rate_hz())?;
        Ok(Self {
            params,
            beside: ctx.beside(),
            receiver: Frontend::new(params, ctx.beside())?,
            packets: Vec::with_capacity(8192),
            player: ProgramPlayer::new(params.program)?,
            report_samples: 0,
            tap_samples: 0,
            was_locked: false,
            ledger: LossLedger::default(),
            datagrams: 0,
        })
    }
}

impl Channel for AtscChannel {
    fn apply(
        &mut self,
        settings: ChannelSettings,
        _out: &mut ChannelOutputs,
    ) -> Result<(), ChannelError> {
        let wanted = params(&settings)?;
        if wanted.standard != self.params.standard || wanted.plp != self.params.plp {
            self.receiver.apply(wanted, self.beside)?;
            self.restart();
        }
        self.player.select(wanted.program);
        self.params = wanted;
        Ok(())
    }

    fn retuned(&mut self, out: &mut ChannelOutputs) {
        self.packets.clear();
        self.receiver.finish(&mut self.packets);
        self.player.push(&self.packets);
        self.player.drain(out);
        self.hand_on_datagrams(out);
    }

    fn process(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs) {
        let rate = self.params.sample_rate_hz();
        self.player.advance(iq.len(), rate);
        self.packets.clear();
        self.receiver.push(iq, &mut self.packets);
        self.tap_symbols(iq.len(), out);
        let locked = self.receiver.locked();
        if self.was_locked && !locked {
            self.player.reset();
        }
        self.was_locked = locked;
        self.player.push(&self.packets);
        self.player.drain(out);
        self.hand_on_datagrams(out);
        self.report_samples += iq.len();
        let every = (rate / REPORTS_PER_SECOND) as usize;
        if self.report_samples >= every {
            self.report_samples %= every;
            self.report(out);
        }
    }
}
