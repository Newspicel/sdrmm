use std::sync::LazyLock;

use num_complex::Complex;
use sdrmm_decoder::broadcast::{
    BroadcastService, BroadcastServiceKind, BroadcastStatus, LossLedger, publish_status,
};
use sdrmm_decoder::pacer::Pacer;
use sdrmm_decoder::{Channel, ChannelCtx, ChannelError, ChannelOutputs, NativeChannel, check_rate};
use sdrmm_media::Media;
use sdrmm_modem::constellation::Constellation;
use sdrmm_wire::{ChannelDescriptor, ChannelSettings, ClickProfile, DecoderFamily, EventContract};
use serde_json::{Map, Value};

use super::{
    HdRadioParams, OCCUPIED_HZ,
    frame::PROGRAMS,
    front::{Front, MOST_POINTS},
    input_rate,
    layout::INPUT_RATE_HZ,
    model::program_label,
    playout::Playout,
    receiver::{Block, Logical},
};

/// Blocks between status reports, about a third of a second.
const REPORT_BLOCKS: u32 = 4;
const SYSTEM: &str = "hd_radio";
const SYSTEM_LABEL: &str = "HD Radio";
/// Symbols of each block the scope sees, a few thousand points a second.
const TAP_SYMBOLS: usize = 4;
/// What the receiver hears in place of samples that never came.
static ERASED: [Complex<f32>; 4096] = [Complex::new(0.0, 0.0); 4096];

static DESCRIPTOR: LazyLock<ChannelDescriptor> = LazyLock::new(|| ChannelDescriptor {
    type_id: "hd_radio".to_owned(),
    name: "HD Radio".to_owned(),
    summary: "NRSC-5 FM and AM: station information and HDC audio".to_owned(),
    family: DecoderFamily::BROADCAST,
    verification: sdrmm_wire::Verification::OnAir,
    bandwidth_hz: 2.0 * OCCUPIED_HZ,
    input_rate_hz: INPUT_RATE_HZ,
    has_audio: true,
    emits: vec![BroadcastStatus::KIND],
    click: ClickProfile::Vocoder,
    ..ChannelDescriptor::default()
});

pub struct HdRadioChannel {
    params: HdRadioParams,
    receiver: Front,
    blocks: u32,
    was_locked: bool,
    playout: Playout,
    media: Media,
    pacer: Pacer,
    ledger: LossLedger,
    bitrate_kbps: [Option<u32>; PROGRAMS],
    scope: Constellation,
    /// Bytes each program's packets brought in this bit rate window, on every logical channel.
    heard_bytes: [usize; PROGRAMS],
    points: Vec<Complex<f32>>,
}

impl HdRadioChannel {
    fn selected(&self) -> usize {
        self.params.service.map_or(0, usize::from)
    }

    fn receive(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs) {
        let mut rest = iq;
        while !rest.is_empty() {
            let (taken, block) = self.receiver.push(rest);
            rest = &rest[taken..];
            if let Some(block) = block {
                if block.pids.is_some() {
                    self.tap_block(out);
                }
                self.take_block(block, out);
            }
        }
    }

    fn take_block(&mut self, block: Block, out: &mut ChannelOutputs) {
        for (lane, decoded) in block.extended.into_iter().enumerate() {
            if decoded.is_some() {
                self.take_frame(Logical::Lane(lane));
            }
        }
        if block.p2.is_some() {
            self.take_frame(Logical::P2);
        }
        if block.p1.is_some() {
            self.take_frame(Logical::P1);
        }
        if block.window {
            self.measure_bitrates();
        }
        self.blocks = self.blocks.wrapping_add(1);
        let locked = self.receiver.locked();
        if locked != self.was_locked || self.blocks.is_multiple_of(REPORT_BLOCKS) {
            self.was_locked = locked;
            self.report(out);
        }
    }

    fn tap_block(&mut self, out: &mut ChannelOutputs) {
        if !out.symbols.wanted() {
            return;
        }
        self.points.clear();
        let rate = self.receiver.points(TAP_SYMBOLS, &mut self.points);
        out.symbols
            .carriers(&self.points, &self.scope, rate, self.receiver.offset_hz());
    }

    /// Plays the selected program's packets from logical channel `channel`'s last frame, and
    /// fills what it lost.
    fn take_frame(&mut self, channel: Logical) {
        let frame = self.receiver.frame(channel);
        let selected = self.selected();
        let lost = frame.lost[selected];
        if lost > 0 {
            self.playout.lose(lost, "HDC packets lost", &mut self.media);
        }
        for (program, packet) in frame.packets() {
            self.heard_bytes[program] += packet.len();
            if program == selected {
                self.playout.packet(packet, &mut self.media);
            }
        }
    }

    fn measure_bitrates(&mut self) {
        let seconds = self.receiver.window_seconds();
        for (rate, bytes) in self.bitrate_kbps.iter_mut().zip(&mut self.heard_bytes) {
            if *bytes > 0 {
                *rate = Some((*bytes as f64 * 8.0 / seconds / 1000.0).round() as u32);
            }
            *bytes = 0;
        }
    }

    fn services(&self) -> Vec<BroadcastService> {
        let station = self.receiver.station();
        let selected = self.selected();
        (0..PROGRAMS)
            .filter_map(|program| {
                let kind = station.programs[program]
                    .map(|listed| listed.kind)
                    .or_else(|| {
                        self.receiver
                            .program(program)
                            .map(|heard| heard.program_type)
                    })?;
                Some(BroadcastService {
                    id: program as u32,
                    label: program_label(program, kind),
                    kind: BroadcastServiceKind::Audio,
                    bitrate_kbps: self.bitrate_kbps[program],
                    language: None,
                    selected: program == selected,
                })
            })
            .collect()
    }

    fn report(&mut self, out: &mut ChannelOutputs) {
        publish_status(out, &self.status(), "service", &mut self.ledger);
    }

    fn status(&self) -> BroadcastStatus {
        let receiver = &self.receiver;
        let station = receiver.station();
        let locked = receiver.locked();
        let (mode, mode_label) = receiver.mode();
        let (frames_ok, frames_bad) = receiver.frame_counts();
        let selected = self.selected();
        let services = self.services();
        let label = services
            .iter()
            .find(|service| service.selected)
            .map(|service| service.label.clone());
        BroadcastStatus {
            system: SYSTEM.to_owned(),
            system_label: SYSTEM_LABEL.to_owned(),
            locked,
            snr_db: if locked { receiver.mer_db() } else { 0.0 },
            frequency_error_hz: receiver.offset_hz() as f32,
            symbol_rate: Some(receiver.symbol_rate()),
            transmission_mode: locked.then_some(mode),
            transmission_mode_label: locked.then_some(mode_label),
            ensemble_id: station.facility_id,
            ensemble_label: station.display_name().map(str::to_owned),
            service_id: locked.then_some(selected as u32),
            label,
            code_rate: locked.then(|| receiver.code_rate().to_owned()),
            bitrate_kbps: self.bitrate_kbps[selected],
            bit_error_rate: locked.then(|| receiver.bit_error_rate()),
            text: station.slogan.owned().or_else(|| station.long_name.owned()),
            dynamic_label: receiver
                .now_playing(selected)
                .owned()
                .or_else(|| station.message.owned()),
            frames_ok,
            frames_bad,
            data_groups_ok: station.frames_ok,
            data_groups_bad: station.frames_bad,
            audio_frames_ok: self.media.audio_frames,
            audio_frames_bad: self
                .media
                .audio_errors
                .saturating_add(self.pacer.dropped_frames),
            audio_error: self.media.audio_error.clone().or_else(|| {
                (self.pacer.dropped_frames > 0).then(|| "Audio buffer overflow".to_owned())
            }),
            services,
            extra: station_extra(station, receiver.p3_mer_db()),
            ..BroadcastStatus::default()
        }
    }
}

/// What only HD Radio says about a station, and the MER of AM's P3 sidebands, under their own
/// keys.
fn station_extra(station: &super::sis::Station, p3_mer_db: Option<f32>) -> Map<String, Value> {
    let mut extra = Map::new();
    let mut put = |key: &str, value: Option<Value>| {
        if let Some(value) = value {
            extra.insert(key.to_owned(), value);
        }
    };
    put("call_sign", station.call_sign.owned().map(Value::from));
    put("country", station.country.owned().map(Value::from));
    put("facility_id", station.facility_id.map(Value::from));
    put("long_name", station.long_name.owned().map(Value::from));
    put("slogan", station.slogan.owned().map(Value::from));
    put("message", station.message.owned().map(Value::from));
    put("latitude", station.latitude.map(Value::from));
    put("longitude", station.longitude.map(Value::from));
    put("p3_mer_db", p3_mer_db.map(Value::from));
    extra
}

impl NativeChannel for HdRadioChannel {
    fn descriptor() -> &'static ChannelDescriptor {
        &DESCRIPTOR
    }

    fn new(ctx: ChannelCtx, settings: ChannelSettings) -> Result<Self, ChannelError> {
        let params: HdRadioParams = settings
            .params
            .parse()
            .map_err(ChannelError::InvalidSettings)?;
        check_rate(ctx, &DESCRIPTOR, input_rate(params.band))?;
        let receiver = Front::new(params.band)?;
        Ok(Self {
            params,
            scope: receiver.scope_table()?,
            pacer: Pacer::for_bursts(receiver.input_rate_hz(), receiver.window_seconds()),
            receiver,
            blocks: 0,
            was_locked: false,
            playout: Playout::default(),
            media: Media::new()?,
            ledger: LossLedger::default(),
            bitrate_kbps: [None; PROGRAMS],
            heard_bytes: [0; PROGRAMS],
            points: Vec::with_capacity(TAP_SYMBOLS * MOST_POINTS),
        })
    }
}

impl Channel for HdRadioChannel {
    fn apply(
        &mut self,
        settings: ChannelSettings,
        _out: &mut ChannelOutputs,
    ) -> Result<(), ChannelError> {
        let wanted: HdRadioParams = settings
            .params
            .parse()
            .map_err(ChannelError::InvalidSettings)?;
        if wanted.band != self.params.band {
            return Err(ChannelError::InvalidSettings(
                "HD Radio band changes the input rate; rebuild the channel".to_owned(),
            ));
        }
        if wanted != self.params {
            self.media.reset();
            self.pacer.reset();
        }
        self.params = wanted;
        Ok(())
    }

    /// Fills the gap with erasures, so the block count holds, the frame's code repairs what it
    /// can and the station, its audio and the reserve stay.
    fn skipped(&mut self, samples: u64, out: &mut ChannelOutputs) -> bool {
        if samples > self.receiver.longest_gap() || !self.receiver.locked() {
            return false;
        }
        let mut left = samples;
        while left > 0 && self.receiver.locked() {
            let count = left.min(ERASED.len() as u64);
            self.receive(&ERASED[..count as usize], out);
            left -= count;
        }
        self.media.drain(self.pacer.burst());
        self.pacer.queue();
        self.pacer.skip(samples);
        true
    }

    fn process(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs) {
        self.receive(iq, out);
        self.media.drain(self.pacer.burst());
        self.pacer.queue();
        self.pacer.release(iq.len(), out);
    }
}

#[cfg(test)]
mod tests {
    use sdrmm_wire::ChannelParams;

    use super::*;
    use crate::hd_radio::fixture::kut;

    /// A gap inside the recording's one whole P1 frame, a tenth of a second long.
    const GAP_AT: usize = 750_000;
    const GAP: usize = 60_000;

    fn channel() -> HdRadioChannel {
        let params =
            ChannelParams::new("hd_radio", &HdRadioParams::default()).expect("hd radio settings");
        HdRadioChannel::new(
            ChannelCtx::at(INPUT_RATE_HZ),
            sdrmm_decoder_test_support::settings(params),
        )
        .expect("builds")
    }

    fn feed(channel: &mut HdRadioChannel, iq: &[Complex<f32>]) {
        let mut out = ChannelOutputs::default();
        for block in iq.chunks(4_096) {
            out.reset();
            channel.process(block, &mut out);
        }
    }

    #[test]
    fn a_short_gap_costs_neither_the_station_nor_the_frame_it_falls_in() {
        let iq = kut();
        let mut channel = channel();
        feed(&mut channel, &iq[..GAP_AT]);
        assert!(channel.receiver.locked());
        let mut out = ChannelOutputs::default();
        assert!(channel.skipped(GAP as u64, &mut out));
        assert!(channel.receiver.locked());
        feed(&mut channel, &iq[GAP_AT + GAP..]);
        assert!(channel.receiver.locked());
        assert_eq!(channel.receiver.frame_counts(), (1, 0));
        let frame = channel.receiver.frame(Logical::P1);
        assert_eq!(frame.packets_bad, 0);
        assert_eq!(
            frame.packets().filter(|(program, _)| *program == 0).count(),
            32
        );
        assert_eq!(channel.receiver.station().call_sign.as_deref(), Some("KUT"));
    }

    #[test]
    fn a_lost_frame_fills_the_time_of_its_packets() {
        use crate::hd_radio::{
            frame::Shape,
            transmit::layer2::{PCI_AUDIO, Pdu, frame, psd},
        };
        let packet = [0u8; 120];
        let packet = packet.as_slice();
        let sent = frame(
            Shape::P1,
            PCI_AUDIO,
            &[Pdu {
                program: 0,
                program_type: 14,
                sequence: 0,
                psd: &psd(0, "Song"),
                packets: &[packet; 32],
            }],
        );
        let mut channel = channel();
        let Front::Fm(receiver) = &mut channel.receiver else {
            panic!("an FM receiver");
        };
        assert!(receiver.frame.push(&sent));
        assert!(!receiver.frame.push(&vec![0; sent.len()]));
        let lost = Block {
            p1: Some(false),
            ..Block::default()
        };
        channel.take_block(lost, &mut ChannelOutputs::default());
        assert_eq!(channel.media.audio_errors, 32);
    }

    #[test]
    fn a_gap_past_a_frame_or_before_the_lock_starts_afresh() {
        let mut channel = channel();
        let mut out = ChannelOutputs::default();
        assert!(!channel.skipped(1, &mut out));
        feed(&mut channel, &kut()[..GAP_AT]);
        assert!(channel.receiver.locked());
        assert!(!channel.skipped(channel.receiver.longest_gap() + 1, &mut out));
    }
}
