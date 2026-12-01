use sdrmm_wire::FilterSpec;
use std::sync::LazyLock;

use crate::datv::DatvCodeRate;
use crate::datv::DatvParams;
use crate::datv::DatvRollOff;
use crate::datv::DatvStandard;
use crate::datv::{SUPERFRAME_KEY, SuperframeStatus};
use num_complex::Complex;
use sdrmm_decoder::broadcast::{
    BroadcastService, BroadcastServiceKind, BroadcastStatus, LossLedger, publish_status,
};
use sdrmm_dsp::{FracResampler, flat_bandwidth_hz};
use sdrmm_modem::{
    constellation::{Constellation, tables},
    linear::{CarrierLoop, LinearDemod, LinearParams, LinearTiming, PhaseDetector},
    pulse::{self, Norm},
};
use sdrmm_wire::{
    ChannelDescriptor, ChannelSettings, ClickProfile, DecoderEvent, DecoderFamily, EventContract,
    EventKind,
};

use super::{
    acquire::{Acquired, Acquisition},
    dvbs2::{
        frame::Constellation as FrameConstellation,
        gse::protocol_name,
        receiver::{Dvbs2Decoder, Dvbs2Output},
        superframe::Settings as SuperframeSettings,
    },
};
use sdrmm_decoder::{Channel, ChannelCtx, ChannelError, ChannelOutputs, NativeChannel, check_rate};
use sdrmm_media::{Codec, Media};
use sdrmm_modem::{
    dvb::{
        PACKET,
        bb::StreamKind,
        dvbs::{DvbsDecoder, DvbsMetrics},
    },
    mpegts::{PesUnit, StreamKind as ElementaryKind, TsDemux},
};

const MIN_INPUT_RATE_HZ: f64 = 2_000_000.0;
const SPS: usize = 4;
const PULSE_SPAN: usize = 8;
const MAX_PROTOCOLS: usize = 8;
/// About this many symbols a second reach the scope, whatever the symbol rate.
const TAP_POINTS_PER_S: f64 = 16_000.0;

/// A DVB-S2 frame constellation as the scope's table, with the scale that brings the frame's
/// symbols to the table's unit power.
struct SecondTable {
    source: Box<FrameConstellation>,
    table: Constellation,
    scale: f32,
}

impl SecondTable {
    fn of(source: Box<FrameConstellation>) -> Option<Self> {
        let count = source.count();
        let points: Vec<Complex<f32>> = (0..count).map(|label| source.point(label)).collect();
        let power = points.iter().map(Complex::norm_sqr).sum::<f32>() / count as f32;
        let labels = (0..count as u32).collect();
        let table = Constellation::from_points(points, labels).ok()?;
        Some(Self {
            source,
            table,
            scale: power.sqrt().recip(),
        })
    }

    fn matches(&self, other: &FrameConstellation) -> bool {
        self.source.count() == other.count()
            && (0..other.count()).all(|label| self.source.point(label) == other.point(label))
    }
}

const fn superframe_settings(params: &DatvParams) -> SuperframeSettings {
    SuperframeSettings {
        reference: params.superframe_reference,
        payload: params.superframe_payload,
        search: params.superframe_search,
    }
}

pub fn occupied_hz(p: &DatvParams) -> f64 {
    (p.symbol_rate * (1.0 + p.roll_off.factor())).round()
}

pub fn input_rate_hz(p: &DatvParams) -> f64 {
    let mut rate = MIN_INPUT_RATE_HZ;
    while flat_bandwidth_hz(rate) < occupied_hz(p) {
        rate *= 2.0;
    }
    rate
}

static DESCRIPTOR: LazyLock<ChannelDescriptor> = LazyLock::new(|| ChannelDescriptor {
    type_id: "datv".to_owned(),
    name: "DATV (DVB-S / S2)".to_owned(),
    summary: "Digital amateur TV over DVB-S and S2".to_owned(),
    family: DecoderFamily::BROADCAST,
    verification: sdrmm_wire::Verification::Experimental,
    bandwidth_hz: occupied_hz(&DatvParams::default()),
    input_rate_hz: input_rate_hz(&DatvParams::default()),
    has_audio: true,
    has_video: true,
    emits: vec![EventKind::BROADCAST_DATA, BroadcastStatus::KIND],
    click: ClickProfile::Vocoder,
    ..ChannelDescriptor::default()
});

fn params(settings: &ChannelSettings) -> Result<DatvParams, ChannelError> {
    sdrmm_decoder::settings_within(settings, super::datv_form)
}

pub fn occupied_band(p: &DatvParams) -> (f64, f64) {
    let half = occupied_hz(p) / 2.0;
    (-half, half)
}

pub fn channel_filter(p: &DatvParams) -> FilterSpec {
    let (_, half) = occupied_band(p);
    let rate = input_rate_hz(p);
    FilterSpec::lowpass(127, half.min(flat_bandwidth_hz(rate) / 2.0))
}

/// The samples a resampled block may run over its nominal length.
const RESAMPLER_SLACK: usize = 2;
/// Acquisition reports once a second, so a block ends one report at most; room for two.
const REPORTS_A_BLOCK: usize = 2;
/// Transport packets a block completes at most: those a DVB-S search releases at once, or
/// those of the DVB-S2 frames it ends.
const PACKETS_A_BLOCK: usize = 256;
/// PES units one packet completes at most: the one its start ends and one it holds whole.
const UNITS_A_PACKET: usize = 2;

/// The DVB-S receiver, with room to search and follow a carrier where it is the one in use.
fn first_decoder(params: &DatvParams) -> DvbsDecoder {
    let decoder = DvbsDecoder::new(params.code_rate.puncture(), params.symbol_rate);
    match params.standard {
        DatvStandard::DvbS => decoder.holding(),
        DatvStandard::DvbS2 => decoder,
    }
}

fn demodulator(standard: DatvStandard, roll_off: DatvRollOff) -> Result<LinearDemod, ChannelError> {
    let constellation = tables::psk_rotated(4, std::f64::consts::FRAC_PI_4)
        .map_err(|error| ChannelError::InvalidSettings(format!("QPSK table: {error}")))?;
    let pulse = pulse::root_raised_cosine(SPS as f64, roll_off.factor(), PULSE_SPAN, Norm::Energy);
    let params = LinearParams::new(constellation, pulse.clone(), SPS)
        .map_err(|error| ChannelError::InvalidSettings(format!("DATV waveform: {error}")))?;
    let carrier = match standard {
        DatvStandard::DvbS => Some(CarrierLoop::new(PhaseDetector::MthPower { m: 4 }, 0.002)),
        DatvStandard::DvbS2 => None,
    };
    Ok(LinearDemod::new(
        &params,
        &pulse,
        LinearTiming::CONTINUOUS,
        carrier,
    ))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MediaSelection {
    program: u16,
    audio: Option<(u16, ElementaryKind)>,
    video: Option<(u16, ElementaryKind)>,
}

pub struct DatvChannel {
    ctx: ChannelCtx,
    params: DatvParams,
    acquisition: Acquisition,
    reports: Vec<Acquired>,
    resampler: FracResampler,
    demod: LinearDemod,
    decoder: DvbsDecoder,
    second: Dvbs2Decoder,
    demux: TsDemux,
    resampled: Vec<Complex<f32>>,
    symbols: Vec<Complex<f32>>,
    packets: Vec<[u8; PACKET]>,
    second_out: Dvbs2Output,
    protocols: Vec<u16>,
    units: Vec<PesUnit>,
    last: Acquired,
    reported: DvbsMetrics,
    ledger: LossLedger,
    video_units: u64,
    audio_units: u64,
    media: Media,
    media_selection: Option<MediaSelection>,
    points: Vec<Complex<f32>>,
    second_table: Option<SecondTable>,
}

impl DatvChannel {
    fn tap_every(&self) -> usize {
        (self.params.symbol_rate / TAP_POINTS_PER_S).ceil().max(1.0) as usize
    }

    fn tap_symbols(&mut self, out: &mut ChannelOutputs) {
        if !out.symbols.wanted() {
            return;
        }
        let rate = self.params.symbol_rate;
        let offset = f64::from(self.frequency_error_hz(self.last));
        if self.params.standard == DatvStandard::DvbS2 {
            self.tap_second(rate, offset, out);
            return;
        }
        self.points.clear();
        self.points
            .extend(self.symbols.iter().step_by(self.tap_every()).copied());
        out.symbols.linear(
            &self.points,
            self.demod.params().constellation(),
            rate,
            offset,
        );
    }

    /// The payload of the frames read, on the active MODCOD's constellation.
    fn tap_second(&mut self, rate: f64, offset: f64, out: &mut ChannelOutputs) {
        let Some(source) = self.second.constellation() else {
            return;
        };
        if self.second.points().is_empty() {
            return;
        }
        if !self
            .second_table
            .as_ref()
            .is_some_and(|table| table.matches(source))
        {
            self.second_table = SecondTable::of(Box::new(*source));
        }
        let Some(table) = &self.second_table else {
            return;
        };
        self.points.clear();
        self.points
            .extend(self.second.points().iter().map(|point| point * table.scale));
        out.symbols.linear(&self.points, &table.table, rate, offset);
    }

    /// The most symbol-spaced samples one block becomes, and the slack of the resampler.
    fn widest(&self) -> usize {
        self.ctx
            .largest_block_at(SPS as f64 * self.params.symbol_rate)
            + RESAMPLER_SLACK
    }

    /// Readies the DVB-S2 receiver where it is the one in use: every codec built and room
    /// for a frame and the packets it carries held, so no frame builds or grows anything.
    fn hold_second(&mut self) {
        if self.params.standard == DatvStandard::DvbS2 {
            self.second.hold(self.widest());
            self.second_out = Dvbs2Output::holding();
        }
    }

    fn rebuild(&mut self) -> Result<(), ChannelError> {
        let rate = input_rate_hz(&self.params);
        self.acquisition = Acquisition::new(self.params.symbol_rate, rate);
        self.resampler = FracResampler::new(SPS as f64 * self.params.symbol_rate / rate);
        self.demod = demodulator(self.params.standard, self.params.roll_off)?;
        self.decoder = first_decoder(&self.params);
        self.second = Dvbs2Decoder::new();
        self.hold_second();
        self.demux.recycle(&mut self.units);
        self.demux.reset();
        self.demux.select(self.params.program);
        self.second.select(self.params.input_stream);
        self.second.superframes(self.params.superframes);
        self.second
            .configure_superframes(superframe_settings(&self.params));
        self.protocols.clear();
        self.last = Acquired::default();
        self.reported = DvbsMetrics::default();
        self.video_units = 0;
        self.audio_units = 0;
        self.media.reset();
        self.media_selection = None;
        Ok(())
    }

    /// Hands on what the DVB-S2 receiver read: its packets to the demultiplexer and its
    /// datagrams as events.
    fn hand_on(&mut self, second: &Dvbs2Output, out: &mut ChannelOutputs) {
        self.packets.extend_from_slice(&second.packets);
        for (index, pdu) in second.pdus.iter().enumerate() {
            out.events
                .push(DecoderEvent::of(&sdrmm_wire::BroadcastData {
                    service_id: self.params.input_stream.map(u32::from),
                    protocol: Some(pdu.protocol),
                    label: pdu.label.clone(),
                    name: format!("GSE-{}-{index}.bin", self.second.metrics.frames_ok),
                    media_type: "application/octet-stream".to_owned(),
                    bytes: pdu.data.clone(),
                }));
            if !self.protocols.contains(&pdu.protocol) && self.protocols.len() < MAX_PROTOCOLS {
                self.protocols.push(pdu.protocol);
                self.protocols.sort_unstable();
            }
        }
    }

    /// Demultiplexes the packets read and plays the programme they carry.
    fn play(&mut self, out: &mut ChannelOutputs) {
        self.demultiplex();
        self.media.drain(out);
    }

    /// Feeds the packets read to the demultiplexer, and each unit a packet completes to the
    /// player at once, its buffer going straight back. However many units a block completes,
    /// the demultiplexer lends no more buffers than one packet fills.
    fn demultiplex(&mut self) {
        let mut units = std::mem::take(&mut self.units);
        for index in 0..self.packets.len() {
            let packet = self.packets[index];
            self.demux.push(&packet, &mut units);
            if !units.is_empty() {
                self.feed(&units);
                self.demux.recycle(&mut units);
            }
        }
        self.units = units;
    }

    fn encapsulated(&self) -> Option<StreamKind> {
        self.second
            .stream
            .filter(|kind| self.params.standard == DatvStandard::DvbS2 && kind.is_encapsulated())
    }

    /// Hands the units that belong to the selected programme's sound and picture to the player.
    fn feed(&mut self, units: &[PesUnit]) {
        let selection = self.demux.program().map(|program| MediaSelection {
            program: program.number,
            audio: program
                .streams
                .iter()
                .find(|s| s.kind.is_audio())
                .map(|s| (s.pid, s.kind)),
            video: program
                .streams
                .iter()
                .find(|s| s.kind.is_video())
                .map(|s| (s.pid, s.kind)),
        });
        if selection != self.media_selection {
            self.media.reset();
            self.media_selection = selection;
        }
        let Some(selection) = &self.media_selection else {
            return;
        };
        for unit in units {
            if let Some((pid, kind)) = selection.audio
                && unit.pid == pid
            {
                self.audio_units += 1;
                if let Some(codec) = Codec::of_stream(kind) {
                    self.media.push(&codec, &unit.payload, unit.pts);
                }
            }
            if let Some((pid, kind)) = selection.video
                && unit.pid == pid
            {
                self.video_units += 1;
                if let Some(codec) = Codec::of_stream(kind) {
                    self.media.push(&codec, &unit.payload, unit.pts);
                }
            }
        }
    }

    fn streams(&self) -> Vec<BroadcastService> {
        self.second
            .streams()
            .into_iter()
            .map(|(isi, _)| BroadcastService {
                id: u32::from(isi),
                label: format!("Stream {isi}"),
                kind: BroadcastServiceKind::Data,
                bitrate_kbps: None,
                language: None,
                selected: self.params.input_stream.is_none_or(|chosen| chosen == isi),
            })
            .collect()
    }

    fn services(&self) -> Vec<BroadcastService> {
        if self.encapsulated().is_some() {
            return self.streams();
        }
        let chosen = self.demux.program().map(|program| program.number);
        self.demux
            .programs()
            .map(|program| {
                let kind = if program.streams.iter().any(|stream| stream.kind.is_video()) {
                    BroadcastServiceKind::Video
                } else if program.streams.iter().any(|stream| stream.kind.is_audio()) {
                    BroadcastServiceKind::Audio
                } else {
                    BroadcastServiceKind::Data
                };
                BroadcastService {
                    id: u32::from(program.number),
                    label: program
                        .name
                        .clone()
                        .unwrap_or_else(|| format!("Program {}", program.number)),
                    kind,
                    bitrate_kbps: None,
                    language: program
                        .streams
                        .iter()
                        .find_map(|stream| stream.language.clone()),
                    selected: chosen == Some(program.number),
                }
            })
            .collect()
    }

    fn text(&self) -> Option<String> {
        if let Some(kind) = self.encapsulated() {
            let parts: Vec<&'static str> = self
                .protocols
                .iter()
                .map(|&protocol| protocol_name(protocol))
                .collect();
            return Some(if parts.is_empty() {
                kind.label().to_owned()
            } else {
                format!("{} + {}", kind.label(), parts.join(" + "))
            });
        }
        let program = self.demux.program()?;
        let mut parts: Vec<&'static str> = program
            .streams
            .iter()
            .map(|stream| stream.kind.label())
            .collect();
        parts.dedup();
        (!parts.is_empty()).then(|| parts.join(" + "))
    }

    fn coding(&self) -> Option<String> {
        match self.params.standard {
            DatvStandard::DvbS => self
                .decoder
                .running()
                .then(|| {
                    self.decoder
                        .lock()
                        .map(|lock| DatvCodeRate::from(lock.rate).label().to_owned())
                })
                .flatten(),
            DatvStandard::DvbS2 => self.second.very_low_mode().map_or_else(
                || {
                    self.second.mode().map(|(modulation, rate)| {
                        format!("{} {}", modulation.label(), rate.label())
                    })
                },
                |mode| Some(format!("VL-SNR {}", mode.label)),
            ),
        }
    }

    fn frames(&self) -> (u32, u32) {
        match self.params.standard {
            DatvStandard::DvbS => {
                let metrics = self.decoder.metrics();
                (metrics.packets_ok, metrics.packets_bad)
            }
            DatvStandard::DvbS2 => {
                let metrics = &self.second.metrics;
                (
                    metrics.frames_ok,
                    metrics
                        .frames_bad
                        .saturating_add(metrics.transport_errors)
                        .saturating_add(metrics.gse.dropped)
                        .saturating_add(metrics.gse.crc_errors),
                )
            }
        }
    }

    /// Frames and packets lost so far: failed codewords, broken transport packets and gaps.
    fn frames_bad(&self) -> u32 {
        self.frames()
            .1
            .saturating_add(self.demux.dropped)
            .saturating_add(self.demux.discontinuities)
    }

    fn frequency_error_hz(&self, acquired: Acquired) -> f32 {
        match self.params.standard {
            DatvStandard::DvbS => acquired.frequency_error_hz,
            DatvStandard::DvbS2 => {
                self.second.frequency_error() * self.params.symbol_rate as f32
                    / std::f32::consts::TAU
            }
        }
    }

    /// The DVB-S2X superframe found, under the `superframe` key the status carries it in.
    fn superframe(&self) -> Option<(String, serde_json::Value)> {
        let identity = self.second.superframe_identity()?;
        let found = SuperframeStatus {
            format: identity.format?,
            sosf: identity.sosf,
            pilot: identity.pilot,
            trailer: identity.trailer,
            reference: identity.reference,
            payload: identity.payload,
        };
        serde_json::to_value(found)
            .ok()
            .map(|found| (SUPERFRAME_KEY.to_owned(), found))
    }

    /// The SNR off the S2 frame headers while frames decode: the power coherence acquisition
    /// reads stays near 1 dB on an APSK carrier, whatever its real SNR.
    fn snr_db(&self, acquired: Acquired) -> f32 {
        match self.params.standard {
            DatvStandard::DvbS => acquired.snr_db,
            DatvStandard::DvbS2 => self
                .second
                .snr_db()
                .filter(|_| self.second.locked())
                .unwrap_or(acquired.snr_db),
        }
    }

    fn bit_error_rate(&mut self) -> Option<f32> {
        let now = self.decoder.metrics();
        let rate = window_bit_error_rate(now, self.reported);
        self.reported = now;
        rate
    }

    fn report(&mut self, acquired: Acquired, out: &mut ChannelOutputs) {
        self.last = acquired;
        let bit_error_rate = match self.params.standard {
            DatvStandard::DvbS => self.bit_error_rate(),
            DatvStandard::DvbS2 => None,
        };
        let program = self.demux.program();
        publish_status(
            out,
            &BroadcastStatus {
                audio_frames_ok: self.media.audio_frames,
                audio_frames_bad: self.media.audio_errors,
                audio_error: self.media.audio_error.clone(),
                video_frames_ok: self.media.video_frames,
                video_frames_bad: self.media.video_errors,
                video_error: self.media.video_error.clone(),
                locked: match self.params.standard {
                    DatvStandard::DvbS => acquired.locked,
                    DatvStandard::DvbS2 => acquired.locked || self.second.locked(),
                },
                snr_db: self.snr_db(acquired),
                frequency_error_hz: self.frequency_error_hz(acquired),
                symbol_rate: Some(self.params.symbol_rate),
                service_id: program.map(|program| u32::from(program.number)),
                label: program.and_then(|program| program.name.clone()),
                ensemble_label: program.and_then(|program| program.provider.clone()),
                code_rate: self.coding(),
                bit_error_rate,
                frames_ok: self.frames().0,
                frames_bad: self.frames_bad(),
                data_error: self
                    .second
                    .superframe_format()
                    .filter(|format| *format > 7)
                    .map(|format| format!("Unsupported superframe format {format}"))
                    .or_else(|| {
                        (self.demux.scrambled > 0)
                            .then(|| "Selected programme is scrambled".to_owned())
                    }),
                text: self.text(),
                services: self.services(),
                extra: self.superframe().into_iter().collect(),
                ..BroadcastStatus::default()
            }
            .with_system(self.params.standard),
            "program",
            &mut self.ledger,
        );
    }
}

/// Bytes Reed-Solomon corrected between two readings of the metrics, per bit sent: a bit error
/// rate that takes one wrong bit for each wrong byte, as holds at the low rates that matter.
fn window_bit_error_rate(now: DvbsMetrics, before: DvbsMetrics) -> Option<f32> {
    DvbsMetrics {
        packets_ok: now.packets_ok.saturating_sub(before.packets_ok),
        packets_bad: now.packets_bad.saturating_sub(before.packets_bad),
        corrected_symbols: now
            .corrected_symbols
            .saturating_sub(before.corrected_symbols),
    }
    .byte_error_rate()
    .map(|rate| rate / 8.0)
}

impl NativeChannel for DatvChannel {
    fn descriptor() -> &'static ChannelDescriptor {
        &DESCRIPTOR
    }
    fn new(ctx: ChannelCtx, settings: ChannelSettings) -> Result<Self, ChannelError> {
        let params = params(&settings)?;
        let rate = input_rate_hz(&params);
        check_rate(ctx, &DESCRIPTOR, rate)?;
        let widest = ctx.largest_block_at(SPS as f64 * params.symbol_rate) + RESAMPLER_SLACK;
        let mut channel = Self {
            ctx,
            params,
            acquisition: Acquisition::new(params.symbol_rate, rate),
            reports: Vec::with_capacity(REPORTS_A_BLOCK),
            resampler: FracResampler::new(SPS as f64 * params.symbol_rate / rate),
            demod: demodulator(params.standard, params.roll_off)?.holding(widest),
            decoder: first_decoder(&params),
            second: Dvbs2Decoder::new(),
            demux: TsDemux::holding(),
            resampled: Vec::with_capacity(widest),
            symbols: Vec::with_capacity(widest),
            packets: Vec::with_capacity(PACKETS_A_BLOCK),
            second_out: Dvbs2Output::default(),
            protocols: Vec::with_capacity(MAX_PROTOCOLS),
            units: Vec::with_capacity(UNITS_A_PACKET),
            last: Acquired::default(),
            reported: DvbsMetrics::default(),
            ledger: LossLedger::default(),
            video_units: 0,
            audio_units: 0,
            media: Media::new()?,
            media_selection: None,
            points: Vec::new(),
            second_table: None,
        };
        channel.hold_second();
        channel.media.enable_clock();
        channel.demux.select(params.program);
        channel.second.select(params.input_stream);
        channel.second.superframes(params.superframes);
        channel
            .second
            .configure_superframes(superframe_settings(&params));
        Ok(channel)
    }
}

impl Channel for DatvChannel {
    fn apply(
        &mut self,
        settings: ChannelSettings,
        _out: &mut ChannelOutputs,
    ) -> Result<(), ChannelError> {
        let wanted = params(&settings)?;
        let rebuild = wanted.symbol_rate != self.params.symbol_rate
            || wanted.standard != self.params.standard
            || wanted.code_rate != self.params.code_rate
            || wanted.roll_off != self.params.roll_off;
        self.params = wanted;
        if rebuild {
            self.rebuild()?;
        } else {
            self.demux.select(wanted.program);
            self.second.select(wanted.input_stream);
            self.second.superframes(wanted.superframes);
            self.second
                .configure_superframes(superframe_settings(&wanted));
        }
        Ok(())
    }

    /// The stream ends here: the DVB-S2 receiver reads the frames it held back for ones to
    /// follow, and what they carry is handed on.
    fn retuned(&mut self, out: &mut ChannelOutputs) {
        if self.params.standard != DatvStandard::DvbS2 {
            return;
        }
        let before = self.second.metrics.frames_ok;
        self.packets.clear();
        let mut second = std::mem::take(&mut self.second_out);
        second.clear();
        self.second.finish(&mut second);
        self.hand_on(&second, out);
        self.second_out = second;
        self.play(out);
        if self.second.metrics.frames_ok != before {
            self.report(self.last, out);
        }
    }

    fn process(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs) {
        self.media.advance(iq.len(), input_rate_hz(&self.params));
        let mut reports = std::mem::take(&mut self.reports);
        reports.clear();
        self.acquisition.push(iq, &mut reports);
        self.resampler.process(iq, &mut self.resampled);
        self.symbols.clear();
        let resampled = std::mem::take(&mut self.resampled);
        self.demod.process(&resampled, &mut self.symbols);
        self.resampled = resampled;
        self.packets.clear();
        let tap_every = if out.symbols.wanted() {
            self.tap_every()
        } else {
            0
        };
        self.second.tap(tap_every);
        let symbols = std::mem::take(&mut self.symbols);
        match self.params.standard {
            DatvStandard::DvbS => self.decoder.push(&symbols, &mut self.packets),
            DatvStandard::DvbS2 => {
                let mut second = std::mem::take(&mut self.second_out);
                second.clear();
                self.second.push(&symbols, &mut second);
                self.hand_on(&second, out);
                self.second_out = second;
            }
        }
        self.symbols = symbols;
        self.tap_symbols(out);
        self.play(out);
        for acquired in &reports {
            self.report(*acquired, out);
        }
        self.reports = reports;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth;
    use sdrmm_decoder::broadcast::latest_status;
    use sdrmm_decoder_test_support::realtime_budget;
    use sdrmm_wire::ChannelParams;

    fn settings_of(params: DatvParams) -> ChannelSettings {
        ChannelSettings {
            frequency_hz: 0.0,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("datv", &params).expect("datv settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        }
    }

    fn open(params: DatvParams) -> DatvChannel {
        DatvChannel::new(ChannelCtx::at(input_rate_hz(&params)), settings_of(params))
            .expect("a DATV channel at its own input rate")
    }

    fn channel(program: Option<u16>) -> DatvChannel {
        open(DatvParams {
            program,
            ..synth::datv::params()
        })
    }

    fn drive(channel: &mut impl Channel, iq: &[Complex<f32>]) -> Vec<BroadcastStatus> {
        let mut statuses = Vec::new();
        let mut out = ChannelOutputs::default();
        for block in iq.chunks(16_384) {
            out.reset();
            channel.process(block, &mut out);
            statuses.extend(latest_status(&out));
        }
        statuses
    }

    #[test]
    fn a_block_that_completes_many_units_borrows_no_buffer_past_its_packet() {
        let mut channel = channel(None);
        let stream = synth::datv::transport(4_000);
        channel.packets.extend_from_slice(&stream[..2_000]);
        channel.demultiplex();
        let before = channel.audio_units + channel.video_units;
        channel.packets.clear();
        channel.packets.extend_from_slice(&stream[2_000..]);
        let allocations = sdrmm_test_support::measure_allocs(|| channel.demultiplex());
        let completed = channel.audio_units + channel.video_units - before;
        assert!(completed > 100, "{completed} units in one block");
        assert_eq!(
            allocations, 0,
            "{completed} units took buffers of their own"
        );
    }

    #[test]
    fn the_channel_rate_follows_the_symbol_rate() {
        let narrow = DatvParams {
            symbol_rate: 333_000.0,
            ..DatvParams::default()
        };
        let wide = DatvParams {
            symbol_rate: 2_330_000.0,
            roll_off: DatvRollOff::Pct25,
            ..DatvParams::default()
        };
        assert_eq!(input_rate_hz(&narrow), 2_000_000.0);
        assert_eq!(input_rate_hz(&wide), 4_000_000.0);
        assert_eq!(
            input_rate_hz(&DatvParams {
                symbol_rate: crate::datv::MAX_DATV_SYMBOL_RATE,
                ..DatvParams::default()
            }),
            8_000_000.0
        );
    }

    #[test]
    fn an_iss_wide_carrier_locks_and_decodes() {
        let params = DatvParams {
            symbol_rate: 2_000_000.0,
            ..synth::datv::params()
        };
        let iq = synth::datv::dvbs_with(1, &params);
        let mut channel = open(params);
        let statuses = drive(&mut channel, &iq);
        let status = statuses.last().expect("a broadcast status");
        assert!(status.locked, "{status:?}");
        assert!(status.frames_ok > 0, "{status:?}");
        assert_eq!(status.label.as_deref(), Some(synth::datv::PROGRAM_NAME));
    }

    #[test]
    fn a_generated_transport_stream_reaches_the_program_table() {
        let iq = synth::datv::dvbs(3);
        let mut channel = channel(None);
        let statuses = drive(&mut channel, &iq);
        let status = statuses.last().expect("a broadcast status");
        assert!(status.locked, "{status:?}");
        assert_eq!(status.system, "dvb_s");
        assert_eq!(status.code_rate.as_deref(), Some("3/4"));
        assert_eq!(status.label.as_deref(), Some(synth::datv::PROGRAM_NAME));
        assert_eq!(
            status.ensemble_label.as_deref(),
            Some(synth::datv::PROVIDER)
        );
        assert_eq!(status.services.len(), 1);
        assert!(status.frames_ok > 20, "{status:?}");
        assert!(channel.video_units > 0, "no video access unit arrived");
        assert!(channel.audio_units > 0, "no audio access unit arrived");
        let mut out = ChannelOutputs::default();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while channel.media.video_frames == 0 && std::time::Instant::now() < until {
            channel
                .media
                .advance(16384, input_rate_hz(&synth::datv::params()));
            channel.media.drain(&mut out);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(
            channel.media.video_frames > 0,
            "{:?}",
            channel.media.video_error
        );
        assert!(
            channel.media.audio_frames > 0,
            "{:?}",
            channel.media.audio_error
        );
    }

    #[test]
    fn the_stream_kinds_are_named_in_the_status_text() {
        let iq = synth::datv::dvbs(3);
        let mut channel = channel(None);
        let statuses = drive(&mut channel, &iq);
        let status = statuses.last().expect("a broadcast status");
        assert_eq!(status.text.as_deref(), Some("MPEG-2 video + MPEG-1 audio"));
        assert_eq!(status.services[0].kind, BroadcastServiceKind::Video);
    }

    fn second_generation() -> DatvChannel {
        open(DatvParams {
            standard: DatvStandard::DvbS2,
            symbol_rate: synth::datv::SYMBOL_RATE,
            ..DatvParams::default()
        })
    }

    #[test]
    fn a_generated_second_generation_stream_reaches_the_program_table() {
        let iq = synth::datv::dvbs2(3).expect("a synthetic signal");
        let mut channel = second_generation();
        let statuses = drive(&mut channel, &iq);
        let status = statuses.last().expect("a broadcast status");
        assert_eq!(status.system, "dvb_s2");
        assert_eq!(status.code_rate.as_deref(), Some("QPSK 3/4"));
        assert_eq!(status.label.as_deref(), Some(synth::datv::PROGRAM_NAME));
        assert!(status.frames_ok > 3, "{status:?}");
        assert_eq!(status.frames_bad, 0, "{status:?}");
        assert!(channel.video_units > 0, "no video access unit arrived");
    }

    /// One faint frame in noise at `es_n0_db`, as a recording that ends just after it.
    fn faint_burst(es_n0_db: f64, seed: u64) -> Vec<Complex<f32>> {
        use crate::datv::dvbs2::frame::Modulation;
        use sdrmm_modem::dvb::ldpc::Rate;
        use sdrmm_modem_test_support::ber::{
            impair::{Awgn, Impairment},
            rng::Rng,
        };

        let burst = synth::datv::dvbs2_burst(1, Modulation::Qpsk, Rate::R1_4, false, true)
            .expect("a synthetic signal");
        let mut iq = vec![Complex::new(0.0, 0.0); 40_000];
        iq.extend(burst);
        iq.resize(iq.len() + 8_000, Complex::new(0.0, 0.0));
        let sigma = (10f64.powf(-es_n0_db / 10.0) / 2.0).sqrt();
        Awgn::with_sigma(sigma).apply(&mut iq, &mut Rng::new(seed));
        iq
    }

    #[test]
    fn a_faint_frame_a_stream_ends_on_is_read_when_the_stream_ends() {
        let mut held = 0;
        for seed in 7..=12 {
            let mut channel = second_generation();
            drive(&mut channel, &faint_burst(1.0, seed));
            let before = channel.second.metrics.frames_ok;
            let mut out = ChannelOutputs::default();
            channel.retuned(&mut out);
            assert_eq!(channel.second.metrics.frames_ok, 1, "seed {seed}");
            if before == 0 {
                held += 1;
                let status = latest_status(&out).expect("a status for the frame read");
                assert_eq!(status.frames_ok, 1, "seed {seed}: {status:?}");
            }
        }
        assert!(held > 0, "no frame waited for the end");
    }

    #[test]
    fn the_higher_order_constellations_reach_the_program_table() {
        use crate::datv::dvbs2::frame::Modulation;
        use sdrmm_modem::dvb::ldpc::Rate;

        for (modulation, rate, label) in [
            (Modulation::Psk8, Rate::R3_5, "8PSK 3/5"),
            (Modulation::Apsk16, Rate::R3_4, "16APSK 3/4"),
            (Modulation::Apsk32, Rate::R5_6, "32APSK 5/6"),
        ] {
            let iq = synth::datv::dvbs2_mode(3, modulation, rate, false, true)
                .expect("a synthetic signal");
            let mut channel = second_generation();
            let statuses = drive(&mut channel, &iq);
            let status = statuses.last().expect("a broadcast status");
            assert_eq!(status.system, "dvb_s2");
            assert_eq!(status.code_rate.as_deref(), Some(label));
            assert!(status.frames_ok > 0, "{label}: {status:?}");
            assert_eq!(status.frames_bad, 0, "{label}: {status:?}");
            assert_eq!(
                status.label.as_deref(),
                Some(synth::datv::PROGRAM_NAME),
                "{status:?}"
            );
            assert!(channel.video_units > 0, "{label} carried no video");
            assert!(status.snr_db > 15.0, "{label}: {status:?}");
        }
    }

    #[test]
    fn the_bit_error_rate_covers_only_the_last_report_window() {
        let before = DvbsMetrics {
            packets_ok: 1_000,
            packets_bad: 10,
            corrected_symbols: 5_000,
        };
        let clean = DvbsMetrics {
            packets_ok: 1_100,
            ..before
        };
        assert_eq!(window_bit_error_rate(clean, before), Some(0.0));
        let noisy = DvbsMetrics {
            packets_ok: 1_100,
            packets_bad: 10,
            corrected_symbols: 5_204,
        };
        let rate = window_bit_error_rate(noisy, before).expect("packets arrived");
        assert!(
            (rate - 204.0 / (100.0 * 204.0 * 8.0)).abs() < 1e-7,
            "{rate}"
        );
        assert_eq!(window_bit_error_rate(before, before), None);
        assert_eq!(
            window_bit_error_rate(DvbsMetrics::default(), before),
            None,
            "a reset decoder starts a fresh window"
        );
    }

    #[test]
    fn s2x_high_order_iq_reaches_programmes_at_a_bounded_cost() {
        use crate::datv::dvbs2::frame::Modulation;
        use sdrmm_modem::dvb::ldpc::Rate;
        /// Four times the signal's own duration, not once: these are the heaviest modcods
        /// the standard defines, and a hosted runner's speed moves by nearly two to one
        /// between runs. A tighter bound would report which machine picked up the job; this
        /// one still catches a decoder that has halved in speed.
        const HEAVIEST_MODCOD_BUDGET_SECONDS: f64 = 8.0;
        for (modulation, rate) in [
            (Modulation::Apsk8, Rate::R100_180),
            (Modulation::Apsk64, Rate::R128_180),
            (Modulation::Apsk128, Rate::R135_180),
            (Modulation::Apsk256, Rate::R116_180),
        ] {
            let iq = synth::datv::dvbs2_mode(2, modulation, rate, false, true)
                .expect("a synthetic signal");
            let mut channel = second_generation();
            let started = std::time::Instant::now();
            let statuses = drive(&mut channel, &iq);
            let elapsed = started.elapsed().as_secs_f64();
            let status = statuses.last().expect("broadcast status");
            assert_eq!(
                status.label.as_deref(),
                Some(synth::datv::PROGRAM_NAME),
                "{modulation:?}: {status:?}"
            );
            assert!(status.frames_ok > 0, "{modulation:?}: {status:?}");
            assert!(
                elapsed < realtime_budget(HEAVIEST_MODCOD_BUDGET_SECONDS),
                "{modulation:?}: {elapsed:.3}s for two seconds of IQ"
            );
        }
    }

    #[test]
    fn an_encapsulated_stream_is_named_and_its_input_streams_listed() {
        let iq = synth::datv::dvbs2_generic(3, &[4, 11]).expect("a synthetic signal");
        let mut channel = second_generation();
        let statuses = drive(&mut channel, &iq);
        let status = statuses.last().expect("a broadcast status");
        assert_eq!(status.system, "dvb_s2");
        assert_eq!(status.text.as_deref(), Some("GSE + IPv4"));
        assert_eq!(status.code_rate.as_deref(), Some("16APSK 3/4"));
        assert!(status.frames_ok > 4, "{status:?}");
        let ids: Vec<u32> = status.services.iter().map(|service| service.id).collect();
        assert_eq!(ids, vec![4, 11]);
        assert!(status.services.iter().all(|service| service.selected));
        assert!(
            status
                .services
                .iter()
                .all(|service| service.kind == BroadcastServiceKind::Data)
        );
    }

    #[test]
    fn only_the_chosen_input_stream_is_read() {
        let iq = synth::datv::dvbs2_generic(3, &[4, 11]).expect("a synthetic signal");
        let mut channel = open(DatvParams {
            standard: DatvStandard::DvbS2,
            symbol_rate: synth::datv::SYMBOL_RATE,
            input_stream: Some(11),
            ..DatvParams::default()
        });
        let statuses = drive(&mut channel, &iq);
        let status = statuses.last().expect("a broadcast status");
        let chosen: Vec<u32> = status
            .services
            .iter()
            .filter(|service| service.selected)
            .map(|service| service.id)
            .collect();
        assert_eq!(chosen, vec![11]);
        assert!(channel.second.metrics.frames_skipped > 0);
    }

    #[test]
    fn a_very_low_signal_stream_reaches_the_program_table() {
        for (header, label) in [(9u8, "VL-SNR BPSK 1/5"), (0, "VL-SNR QPSK 2/9")] {
            let iq = synth::datv::dvbs2_very_low(8, header).expect("a synthetic signal");
            let mut channel = second_generation();
            let statuses = drive(&mut channel, &iq);
            let status = statuses.last().expect("a broadcast status");
            assert_eq!(status.system, "dvb_s2");
            assert_eq!(status.code_rate.as_deref(), Some(label));
            assert!(status.frames_ok > 0, "{label}: {status:?}");
            assert_eq!(status.frames_bad, 0, "{label}: {status:?}");
            assert_eq!(
                status.label.as_deref(),
                Some(synth::datv::PROGRAM_NAME),
                "{status:?}"
            );
            assert!(channel.video_units > 0, "{label} carried no video");
        }
    }

    #[test]
    fn noise_reports_neither_a_lock_nor_a_program() {
        let len = 2 * input_rate_hz(&synth::datv::params()) as usize;
        let iq = sdrmm_decoder_test_support::complex_noise(0x0bad_c0de, 1.0, len);
        let mut channel = channel(None);
        let statuses = drive(&mut channel, &iq);
        assert!(statuses.iter().all(|status| !status.locked));
        assert!(statuses.iter().all(|status| status.services.is_empty()));
    }

    #[test]
    fn the_higher_order_constellations_keep_ahead_of_the_channel_rate() {
        use crate::datv::dvbs2::frame::Modulation;
        use sdrmm_modem::dvb::ldpc::Rate;

        let iq = synth::datv::dvbs2_mode(2, Modulation::Apsk32, Rate::R5_6, false, true)
            .expect("a synthetic signal");
        let mut channel = second_generation();
        let started = std::time::Instant::now();
        let statuses = drive(&mut channel, &iq);
        let elapsed = started.elapsed().as_secs_f64();
        let seconds = iq.len() as f64 / input_rate_hz(&synth::datv::params());
        assert!(
            statuses.last().is_some_and(|status| status.frames_ok > 0),
            "no 32APSK frame decoded, so the timing proves nothing"
        );
        assert!(
            elapsed < realtime_budget(seconds),
            "{seconds:.2} s of 32APSK took {elapsed:.2} s"
        );
    }

    #[test]
    fn a_very_low_signal_frame_keeps_ahead_of_the_channel_rate() {
        let iq = synth::datv::dvbs2_very_low(2, 0).expect("a synthetic signal");
        let mut channel = second_generation();
        let started = std::time::Instant::now();
        let statuses = drive(&mut channel, &iq);
        let elapsed = started.elapsed().as_secs_f64();
        let seconds = iq.len() as f64 / input_rate_hz(&synth::datv::params());
        assert!(
            statuses.last().is_some_and(|status| status.frames_ok > 0),
            "no VL-SNR frame decoded, so the timing proves nothing"
        );
        assert!(
            elapsed < realtime_budget(seconds),
            "{seconds:.2} s of VL-SNR took {elapsed:.2} s"
        );
    }

    #[test]
    fn decoding_keeps_ahead_of_the_channel_rate() {
        let iq = synth::datv::dvbs(2);
        let mut channel = channel(None);
        let started = std::time::Instant::now();
        drive(&mut channel, &iq);
        let elapsed = started.elapsed().as_secs_f64();
        let seconds = iq.len() as f64 / input_rate_hz(&synth::datv::params());
        assert!(
            elapsed < realtime_budget(seconds),
            "{seconds:.2} s of DATV took {elapsed:.2} s"
        );
    }

    /// `clean` turned `turn` radians a sample, `esn0_db` above the noise at four samples a symbol.
    fn in_noise(clean: &[Complex<f32>], esn0_db: f64, turn: f64, seed: u64) -> Vec<Complex<f32>> {
        let turned =
            sdrmm_decoder_test_support::frequency_shift(clean, turn / std::f64::consts::TAU, 1.0);
        sdrmm_decoder_test_support::at_snr_in(&turned, esn0_db, 0.25, seed)
    }

    fn s2_frames(
        modulation: crate::datv::dvbs2::frame::Modulation,
        rate: sdrmm_modem::dvb::ldpc::Rate,
        pilots: bool,
        esn0_db: f32,
        offset: f32,
    ) -> (u32, u32) {
        let clean = synth::datv::dvbs2_mode(2, modulation, rate, false, pilots)
            .expect("a synthetic signal");
        let iq = in_noise(&clean, f64::from(esn0_db), f64::from(offset), 0x2468_ace1);
        let mut channel = second_generation();
        let statuses = drive(&mut channel, &iq);
        statuses
            .last()
            .map_or((0, 0), |s| (s.frames_ok, s.frames_bad))
    }

    #[test]
    fn second_generation_decodes_near_threshold_with_a_carrier_offset() {
        use crate::datv::dvbs2::frame::Modulation;
        use sdrmm_modem::dvb::ldpc::Rate;
        for (name, modulation, rate, pilots, esn0_db, offset) in [
            (
                "QPSK 1/2 with pilots",
                Modulation::Qpsk,
                Rate::R1_2,
                true,
                0.0,
                0.0012,
            ),
            (
                "QPSK 1/2 without pilots",
                Modulation::Qpsk,
                Rate::R1_2,
                false,
                1.0,
                -0.0006,
            ),
            (
                "8PSK 3/4 with pilots",
                Modulation::Psk8,
                Rate::R3_4,
                true,
                6.0,
                -0.0006,
            ),
            (
                "8PSK 3/4 without pilots",
                Modulation::Psk8,
                Rate::R3_4,
                false,
                7.0,
                0.0003,
            ),
        ] {
            let (ok, bad) = s2_frames(modulation, rate, pilots, esn0_db, offset);
            assert!(
                ok >= 12 && bad <= 2,
                "{name} at {esn0_db} dB, offset {offset}: {ok} good, {bad} bad frames"
            );
        }
    }

    #[test]
    fn every_bad_frame_the_status_reports_is_booked_as_rejected() {
        let iq = in_noise(&synth::datv::dvbs(2), 3.0, 0.002, 0x1357_9bdf);
        let mut channel = sdrmm_decoder_test_support::Tallied::new(channel(None));
        let statuses = drive(&mut channel, &iq);
        let reported = statuses.last().map_or(0, |status| status.frames_bad);
        assert!(reported > 0, "the noise was too kind to test anything");
        assert!(
            channel.losses().rejected() >= reported,
            "{} booked, {reported} reported",
            channel.losses().rejected()
        );
    }

    #[test]
    fn first_generation_decodes_in_noise_with_a_carrier_offset() {
        let clean = synth::datv::dvbs(2);
        let iq = in_noise(&clean, 5.0, 0.002, 0x1357_9bdf);
        let mut channel = channel(None);
        let statuses = drive(&mut channel, &iq);
        let (ok, bad) = statuses
            .last()
            .map_or((0, 0), |s| (s.frames_ok, s.frames_bad));
        assert!(ok >= 300 && bad * 20 <= ok, "{ok} good, {bad} bad packets");
    }

    #[test]
    fn superframed_second_generation_keeps_decoding() {
        let iq = synth::datv::dvbs2_superframes(4).expect("a synthetic signal");
        let mut channel = open(DatvParams {
            standard: DatvStandard::DvbS2,
            superframes: true,
            symbol_rate: synth::datv::SYMBOL_RATE,
            ..DatvParams::default()
        });
        let statuses = drive(&mut channel, &iq);
        let status = statuses.last().expect("a broadcast status");
        assert!(status.frames_ok >= 30, "{status:?}");
    }

    #[test]
    fn every_annex_e_format_decodes_through_the_channel() {
        for format in 2..=7u8 {
            let iq = synth::datv::dvbs2_annex_e(format, if format < 6 { 3 } else { 6 })
                .expect("a synthetic signal");
            let mut channel = open(DatvParams {
                standard: DatvStandard::DvbS2,
                superframes: true,
                symbol_rate: synth::datv::SYMBOL_RATE,
                ..DatvParams::default()
            });
            let statuses = drive(&mut channel, &iq);
            let status = statuses.last().expect("a broadcast status");
            assert!(status.frames_ok >= 8, "format {format}: {status:?}");
            assert_eq!(status.frames_bad, 0, "format {format}: {status:?}");
            assert_eq!(
                SuperframeStatus::of(status).map(|superframe| superframe.format),
                Some(format)
            );
            assert!(status.data_error.is_none(), "format {format}: {status:?}");
        }
    }

    fn scope(channel: &mut DatvChannel, iq: &[Complex<f32>]) -> sdrmm_decoder::SymbolTap {
        let mut out = ChannelOutputs::default();
        out.symbols.set_wanted(true);
        let mut tap = sdrmm_decoder::SymbolTap::default();
        for block in iq.as_chunks::<16_384>().0 {
            out.reset();
            channel.process(block, &mut out);
            if out.symbols.plane.is_some() {
                tap = std::mem::take(&mut out.symbols);
                out.symbols.set_wanted(true);
            }
        }
        tap
    }

    #[test]
    fn the_scope_sees_four_tight_dvbs_qpsk_clusters() {
        let iq = synth::datv::dvbs(1);
        let tap = scope(&mut channel(None), &iq);
        assert_eq!(tap.plane, Some(sdrmm_wire::SymbolPlane::Complex));
        assert_eq!(tap.reference.len(), 8);
        assert!(tap.symbols.len() >= 2 * 100, "{} values", tap.symbols.len());
        assert_eq!(tap.symbol_rate, synth::datv::params().symbol_rate);
        assert!(tap.evm < 0.1, "EVM {}", tap.evm);
    }

    #[test]
    fn the_scope_draws_the_active_modcod_constellation() {
        use crate::datv::dvbs2::frame::Modulation;
        use sdrmm_modem::dvb::ldpc::Rate;

        let iq = synth::datv::dvbs2_mode(1, Modulation::Apsk16, Rate::R3_4, false, true)
            .expect("a synthetic signal");
        let tap = scope(&mut second_generation(), &iq);
        assert_eq!(tap.plane, Some(sdrmm_wire::SymbolPlane::Complex));
        assert_eq!(tap.reference.len(), 2 * 16);
        assert!(tap.symbols.len() >= 2 * 100, "{} values", tap.symbols.len());
        assert_eq!(tap.symbol_rate, synth::datv::SYMBOL_RATE);
        assert!(tap.evm < 0.1, "EVM {}", tap.evm);
    }

    #[test]
    fn the_scope_draws_very_low_signal_frames_on_their_own_constellation() {
        for (header, points) in [(9u8, 2), (4, 2), (0, 4)] {
            let iq = synth::datv::dvbs2_very_low(2, header).expect("a synthetic signal");
            let tap = scope(&mut second_generation(), &iq);
            assert_eq!(tap.plane, Some(sdrmm_wire::SymbolPlane::Complex));
            assert_eq!(tap.reference.len(), 2 * points, "header {header}");
            assert!(
                tap.symbols.len() >= 2 * 100,
                "header {header}: {} values",
                tap.symbols.len()
            );
            assert!(tap.evm < 0.1, "header {header}: EVM {}", tap.evm);
        }
    }

    #[test]
    fn the_scope_draws_superframe_bursts() {
        let iq = synth::datv::dvbs2_annex_e(2, 3).expect("a synthetic signal");
        let mut channel = open(DatvParams {
            standard: DatvStandard::DvbS2,
            superframes: true,
            symbol_rate: synth::datv::SYMBOL_RATE,
            ..DatvParams::default()
        });
        let tap = scope(&mut channel, &iq);
        assert_eq!(tap.plane, Some(sdrmm_wire::SymbolPlane::Complex));
        assert_eq!(tap.reference.len(), 2 * 4);
        assert!(tap.symbols.len() >= 2 * 100, "{} values", tap.symbols.len());
        assert!(tap.evm < 0.1, "EVM {}", tap.evm);
    }
}
