use sdrmm_wire::FilterSpec;
use std::sync::LazyLock;

use crate::dab::DabMode;
use crate::dab::DabParams;
use crate::dab::DabTransmissionMode;
use num_complex::Complex;
use sdrmm_decoder::broadcast::{
    BroadcastService, BroadcastServiceKind, BroadcastStatus, LossLedger, publish_status,
};
use sdrmm_dsp::{ERASURE, Nco, Soft};
use sdrmm_modem::{
    constellation::{Constellation, tables},
    ofdm::dab::{FrameSync, Mode, SymbolDemod, TransmissionMode},
};
use sdrmm_wire::{
    ChannelDescriptor, ChannelSettings, ClickProfile, DecoderFamily, EventContract, EventKind,
};

use super::{
    TRANSMISSION_MODES,
    data::ServiceData,
    fic::{FIB_BYTES, FRAME_FIBS, FicDecoder},
    fig::{Audio, Ensemble, SubChannel},
    msc::{CIF_BITS, Fragment, LOGICAL_BYTES, SubChannelDecoder, subchannel_range},
    plus,
    prs::PrsProbe,
    superframe::{AudioFormat, CIF_TIME, Superframe, SuperframeAssembler},
    sync::{self, Aligner, MIN_COHERENCE, SEARCH, Tracker},
};
use sdrmm_codec::mp2::LayerTwoAudio;
use sdrmm_decoder::pacer::Pacer;
use sdrmm_decoder::{
    Channel, ChannelCtx, ChannelError, ChannelOutputs, NativeChannel, check_input_rate,
};
use sdrmm_media::Media;

const INPUT_RATE_HZ: f64 = 2_048_000.0;
const BANDWIDTH_HZ: f64 = 1_536_000.0;
const MAX_OFFSET_HZ: f64 = 40_000.0;
const REPORT_FRAMES: u32 = 5;
const REDETECT_FRAMES: u32 = 40;
const LOCK_QUALITY: f32 = 0.5;
/// Mode I, whose frame is the longest and carries the most bits.
const LONGEST: Mode = Mode::new(TransmissionMode::I);
/// Samples kept at most: two frames while no frame is in sight, then the search for the next
/// and that frame whole.
const PENDING: usize = 3 * LONGEST.frame() + LONGEST.symbol();

static DESCRIPTOR: LazyLock<ChannelDescriptor> = LazyLock::new(|| ChannelDescriptor {
    type_id: "dab".to_owned(),
    name: "DAB / DAB+".to_owned(),
    summary: "DAB and DAB+ digital radio".to_owned(),
    family: DecoderFamily::BROADCAST,
    verification: sdrmm_wire::Verification::OnAir,
    bandwidth_hz: BANDWIDTH_HZ,
    input_rate_hz: INPUT_RATE_HZ,
    has_audio: true,
    emits: vec![EventKind::BROADCAST_DATA, BroadcastStatus::KIND],
    click: ClickProfile::Vocoder,
    ..ChannelDescriptor::default()
});

fn params(settings: &ChannelSettings) -> Result<DabParams, ChannelError> {
    settings
        .params
        .parse()
        .map_err(ChannelError::InvalidSettings)
}

pub fn occupied_band() -> (f64, f64) {
    (-BANDWIDTH_HZ / 2.0, BANDWIDTH_HZ / 2.0)
}

pub fn channel_filter() -> FilterSpec {
    FilterSpec::lowpass(127, BANDWIDTH_HZ / 2.0 + MAX_OFFSET_HZ)
}

#[derive(Clone, Copy)]
struct Selection {
    service: u32,
    subchannel: SubChannel,
    /// Whether its logical frames assemble into DAB+ superframes.
    superframes: bool,
    audio: Audio,
    packet: Option<super::packet::Config>,
}

struct Chain {
    transmission: DabTransmissionMode,
    demod: SymbolDemod,
    probe: PrsProbe,
    fic: FicDecoder,
    window: Vec<Complex<f32>>,
}

impl Chain {
    fn new(transmission: DabTransmissionMode) -> Self {
        Self {
            transmission,
            demod: SymbolDemod::for_mode(transmission.into()),
            probe: PrsProbe::for_mode(transmission),
            fic: FicDecoder::for_mode(transmission),
            window: vec![Complex::new(0.0, 0.0); Mode::new(transmission.into()).useful],
        }
    }
}

pub struct DabChannel {
    params: DabParams,
    transmission: Option<DabTransmissionMode>,
    active: DabTransmissionMode,
    spares: Vec<Chain>,
    mode: Mode,
    sync: FrameSync,
    demod: SymbolDemod,
    probe: PrsProbe,
    tracker: Tracker,
    fic: FicDecoder,
    ensemble: Ensemble,
    pending: Vec<Complex<f32>>,
    origin: u64,
    search: Option<(usize, usize)>,
    window: Vec<Complex<f32>>,
    mixer: Nco,
    aligner: Aligner,
    symbols: Vec<Soft>,
    fibs: Vec<[u8; FIB_BYTES]>,
    logical: Vec<u8>,
    selection: Option<Selection>,
    decoder: SubChannelDecoder,
    assembler: SuperframeAssembler,
    audio: LayerTwoAudio,
    media: Media,
    playout: plus::Playout,
    data: ServiceData,
    pacer: Pacer,
    ledger: LossLedger,
    frames: u32,
    frequency_error_hz: f32,
    snr_db: f32,
    superframes: u32,
    units: u32,
    last_format: Option<AudioFormat>,
    locked: bool,
    samples_without_frame: usize,
    unlocked_frames: u32,
    dqpsk: Constellation,
    points: Vec<Complex<f32>>,
}

fn derotate(
    mixer: &mut Nco,
    source: &[Complex<f32>],
    target: &mut [Complex<f32>],
    offset: f64,
    cycles_per_sample: f64,
) {
    mixer.set_turns(-cycles_per_sample);
    mixer.set_phase(-cycles_per_sample * offset);
    mixer.mix_into(source, target);
}

impl DabChannel {
    fn adopt(&mut self, transmission: DabTransmissionMode) {
        if let Some(spare) = self
            .spares
            .iter_mut()
            .find(|spare| spare.transmission == transmission)
            && transmission != self.active
        {
            std::mem::swap(&mut self.demod, &mut spare.demod);
            std::mem::swap(&mut self.probe, &mut spare.probe);
            std::mem::swap(&mut self.fic, &mut spare.fic);
            std::mem::swap(&mut self.window, &mut spare.window);
            spare.transmission = self.active;
            self.active = transmission;
        }
        self.transmission = Some(self.active);
        self.mode = Mode::new(self.active.into());
        self.sync = FrameSync::for_mode(self.active.into());
        self.demod.reset();
        self.fic.reset();
        self.unlocked_frames = 0;
    }

    fn forget_mode(&mut self) {
        if self.params.transmission_mode == DabTransmissionMode::Auto {
            self.transmission = None;
            self.sync = FrameSync::any_mode();
            self.tracker.forget();
            self.unlocked_frames = 0;
        }
    }

    fn discard(&mut self, count: usize) {
        let count = count.min(self.pending.len());
        self.pending.drain(..count);
        self.origin += count as u64;
    }

    fn stop_audio(&mut self) {
        self.audio.reset();
        self.media.reset();
        self.data.reset();
        self.pacer.reset();
    }

    fn collect_audio(&mut self, out: &mut ChannelOutputs) {
        let burst = self.pacer.burst();
        self.audio.drain(&mut burst.audio_pcm);
        self.media.drain(burst);
        self.pacer.queue();
        self.data.drain(out);
    }

    fn next_search(&self, null: Option<usize>) -> Option<(usize, usize)> {
        if let Some(next) = self.tracker.next() {
            let at = (next - self.origin as f64).round().max(0.0) as usize;
            let half = self.mode.guard / 2;
            return Some((at.saturating_sub(half), 2 * half));
        }
        let at = self.pending.len().saturating_sub(null?);
        Some((at.saturating_sub(SEARCH), 2 * SEARCH))
    }

    fn detect(&mut self, from: usize, span: usize) -> bool {
        if self.pending.len() < from + span + sync::detect_span() {
            return false;
        }
        if let Some(found) = sync::detect(&mut self.aligner, &self.pending, from, span) {
            self.adopt(found);
            self.take_frame()
        } else {
            self.search = None;
            self.discard(from + span);
            false
        }
    }

    fn take_frame(&mut self) -> bool {
        let Some((from, span)) = self.search else {
            return false;
        };
        if self.transmission.is_none() {
            return self.detect(from, span);
        }
        if self.pending.len() < from + span + self.mode.frame_samples() + self.mode.symbol() {
            return false;
        }
        self.search = None;
        if let Some(useful) = self.acquire(from, span)
            && self.demodulate(useful)
        {
            self.discard(useful - self.mode.guard + self.mode.frame_samples());
            return true;
        }
        self.tracker.missed(self.mode);
        self.discard(from + span);
        self.lose_frame();
        false
    }

    /// Keeps the time deinterleaver and the superframes in step over a frame that never came,
    /// its bits erased; once the frame timing is gone too, both start over.
    fn lose_frame(&mut self) {
        if self.tracker.next().is_none() {
            self.restart_msc();
            return;
        }
        let bits = self.mode.fic_symbols * self.mode.symbol_bits() + self.mode.cifs * CIF_BITS;
        self.symbols.clear();
        self.symbols.resize(bits, ERASURE);
        self.read_msc();
    }

    fn restart_msc(&mut self) {
        let Some(selection) = self.selection else {
            return;
        };
        let protection = selection.subchannel.protection;
        self.decoder.tune(protection);
        if selection.superframes {
            self.assembler.start(protection.frame_bits() / 8);
        }
    }

    fn acquire(&mut self, from: usize, span: usize) -> Option<usize> {
        let drift = self.tracker.drift;
        let (coherence, at) = self
            .aligner
            .align(self.mode, &self.pending, from, span, drift);
        if coherence < MIN_COHERENCE {
            return None;
        }
        let phase = sync::prefix_phase(self.mode, &self.pending, at, drift);
        let frequency = self.tracker.refined(self.mode, phase);
        let start = at + self.mode.guard - self.mode.backoff();
        let source = self.pending.get(start..start + self.mode.useful)?;
        derotate(&mut self.mixer, source, &mut self.window, 0.0, frequency);
        let shifts = sync::shifts(self.mode, frequency, MAX_OFFSET_HZ / INPUT_RATE_HZ);
        let probe = self.probe.probe(&self.window, shifts)?;
        let useful = usize::try_from(start as i64 + i64::from(probe.first_path)).ok()?;
        if useful < self.mode.guard {
            return None;
        }
        let frequency = frequency + f64::from(probe.shift) / self.mode.useful as f64;
        let origin = self.origin as f64;
        self.tracker.locked(
            self.mode,
            frequency,
            origin + start as f64 - probe.mean_delay,
            origin + (useful - self.mode.guard) as f64,
        );
        self.frequency_error_hz = (frequency * INPUT_RATE_HZ) as f32;
        Some(useful)
    }

    fn demodulate(&mut self, useful: usize) -> bool {
        self.symbols.clear();
        self.demod.reset();
        let first = (useful - self.mode.backoff()) as f64;
        for index in 0..self.mode.symbols {
            let start = sync::symbol_start(self.mode, first, index, self.tracker.drift);
            let whole = start.floor();
            let at = whole as usize;
            let Some(source) = self.pending.get(at..at + self.mode.useful) else {
                return false;
            };
            derotate(
                &mut self.mixer,
                source,
                &mut self.window,
                whole - useful as f64,
                self.tracker.frequency,
            );
            self.demod
                .demodulate(&self.window, (start - whole) as f32, &mut self.symbols);
        }
        self.snr_db = self.demod.snr_db();
        true
    }

    fn read_fic(&mut self) {
        let end = self.mode.fic_symbols * self.mode.symbol_bits();
        let Some(fic) = self.symbols.get(..end) else {
            return;
        };
        self.fibs.clear();
        for block in fic.chunks(self.mode.fic_block_bits()) {
            self.fic.block(block, &mut self.fibs);
        }
        for fib in &self.fibs {
            self.ensemble.absorb(fib);
        }
    }

    fn choose(&mut self) {
        let wanted = self.params.service_id;
        let chosen = self.ensemble.playable().find(|(service, _)| {
            wanted.is_none_or(|id| id == service.id)
                && if service.data {
                    wanted.is_some()
                } else {
                    match self.params.mode {
                        DabMode::Auto => true,
                        DabMode::Dab => service.audio == Audio::Mp2,
                        DabMode::DabPlus => service.audio == Audio::AacPlus,
                    }
                }
        });
        let Some((service, subchannel)) =
            chosen.map(|(service, subchannel)| (*service, *subchannel))
        else {
            if self.selection.take().is_some() {
                self.stop_audio();
            }
            return;
        };
        let packet = self.ensemble.packet_config(&service);
        self.data.select(service.id, service.mot_app);
        if self.selection.as_ref().is_some_and(|current| {
            current.service == service.id
                && current.subchannel == subchannel
                && current.audio == service.audio
                && current.packet == packet
        }) {
            return;
        }
        let frame_bytes = subchannel.protection.frame_bits() / 8;
        self.decoder.tune(subchannel.protection);
        self.selection = Some(Selection {
            service: service.id,
            subchannel,
            superframes: service.audio == Audio::AacPlus && self.assembler.start(frame_bytes),
            audio: service.audio,
            packet,
        });
        self.superframes = 0;
        self.units = 0;
        self.last_format = None;
        self.audio.reset();
        self.media.reset();
        self.data.reset();
        self.pacer.reset();
        self.data.select(service.id, service.mot_app);
    }

    fn read_msc(&mut self) {
        let Some(selection) = self.selection else {
            return;
        };
        let Some((low, high)) =
            subchannel_range(selection.subchannel.start_cu, selection.subchannel.size_cu)
        else {
            return;
        };
        let base = self.mode.fic_symbols * self.mode.symbol_bits();
        for cif in 0..self.mode.cifs {
            let start = base + cif * CIF_BITS;
            let Some(fragment) = self.symbols.get(start + low..start + high) else {
                return;
            };
            match self.decoder.frame(fragment, &mut self.logical) {
                Fragment::Filling => continue,
                Fragment::WrongSize { expected, got } => {
                    let reason = format!("DAB sub-channel fragment is {got} bits, not {expected}");
                    if selection.packet.is_some() {
                        self.data.failed(reason);
                    } else if selection.superframes && self.superframes > 0 {
                        self.media.lose_time(CIF_TIME, 1, &reason);
                    } else {
                        self.media.lose_unplaced(1, &reason);
                    }
                    continue;
                }
                Fragment::Ready => {}
            }

            if let Some(config) = selection.packet {
                self.data.packets(config, &self.logical);
                continue;
            }
            if selection.audio == Audio::Mp2 {
                self.audio.push(&self.logical);
                self.data.mp2(&self.logical);
            }
            if !selection.superframes {
                continue;
            }
            match self.assembler.frame(&self.logical) {
                Superframe::Pending => {}
                Superframe::Lost(cifs) => {
                    if self.superframes > 0 {
                        let cifs = u32::try_from(cifs).unwrap_or(u32::MAX);
                        self.media
                            .lose_time(CIF_TIME * cifs, cifs, "DAB+ superframe lost");
                    }
                }
                Superframe::Ready(units) => {
                    self.superframes += 1;
                    self.units += units.count() as u32;
                    if units.dropped > 0 {
                        self.playout.lose(
                            units.dropped,
                            units.format,
                            "DAB+ access-unit CRC failure",
                            &mut self.media,
                        );
                    }
                    for unit in self.assembler.units(&units) {
                        self.data.access_unit(unit);
                        self.playout.unit(unit, units.format, &mut self.media);
                    }
                    self.last_format = Some(units.format);
                }
            }
        }
    }

    fn step(&mut self, sample: Complex<f32>, out: &mut ChannelOutputs) {
        self.samples_without_frame = self.samples_without_frame.saturating_add(1);
        if self.samples_without_frame >= 3 * self.mode.frame() && self.locked {
            self.lose_signal(out);
        }
        self.pending.push(sample);
        let null = self.sync.push(sample);
        self.settle(null, out);
    }

    fn settle(&mut self, null: Option<usize>, out: &mut ChannelOutputs) {
        if self.search.is_none() {
            self.search = self.next_search(null);
        }
        if self.search.is_none() && self.pending.len() > 2 * self.mode.frame() {
            self.discard(self.mode.frame());
        }
        if self.take_frame() {
            self.decode_frame(out);
        }
    }

    /// How many samples [`Self::step`] would only buffer and feed to the null detector: no
    /// signal loss, no frame due, no discard, and no search waiting on anything but a null.
    fn quiet_samples(&self) -> usize {
        let mut run = usize::MAX;
        if self.locked {
            run = (3 * self.mode.frame()).saturating_sub(self.samples_without_frame + 1);
        }
        let due = match self.search {
            None if self.tracker.next().is_some() => return 0,
            None => 2 * self.mode.frame() + 1,
            Some((from, span)) if self.transmission.is_none() => from + span + sync::detect_span(),
            Some((from, span)) => from + span + self.mode.frame_samples() + self.mode.symbol(),
        };
        run.min(due.saturating_sub(self.pending.len() + 1))
    }

    /// Buffers a quiet run in one go; when no frame is being searched for, a null ends the run
    /// early and is handled exactly as a single [`Self::step`] would.
    fn absorb(&mut self, run: &[Complex<f32>], out: &mut ChannelOutputs) -> usize {
        let watching = self.search.is_none();
        let mut used = 0;
        let mut null = None;
        while used < run.len() {
            let Some((index, window)) = self.sync.scan(&run[used..]) else {
                used = run.len();
                break;
            };
            used += index + 1;
            if watching {
                null = Some(window);
                break;
            }
        }
        self.pending.extend_from_slice(&run[..used]);
        self.samples_without_frame = self.samples_without_frame.saturating_add(used);
        if null.is_some() {
            self.settle(null, out);
        }
        used
    }

    fn system(&self) -> DabMode {
        let generation = self
            .selection
            .as_ref()
            .map_or(self.params.mode, |selection| match selection.audio {
                Audio::AacPlus => DabMode::DabPlus,
                Audio::Mp2 => DabMode::Dab,
            });
        match generation {
            DabMode::DabPlus => DabMode::DabPlus,
            DabMode::Auto | DabMode::Dab => DabMode::Dab,
        }
    }

    fn services(&self) -> Vec<BroadcastService> {
        let chosen = self.selection.as_ref().map(|selection| selection.service);
        self.ensemble
            .playable()
            .map(|(service, subchannel)| BroadcastService {
                id: service.id,
                label: service
                    .label
                    .and_then(|label| label.text())
                    .unwrap_or_else(|| format!("{:04X}", service.id)),
                kind: if service.data {
                    BroadcastServiceKind::Data
                } else {
                    BroadcastServiceKind::Audio
                },
                bitrate_kbps: Some(u32::from(subchannel.bitrate_kbps)),
                language: None,
                selected: chosen == Some(service.id),
            })
            .collect()
    }

    fn decode_frame(&mut self, out: &mut ChannelOutputs) {
        self.samples_without_frame = 0;
        self.tap_symbols(out);
        self.read_fic();
        out.book(&mut self.ensemble.lost);
        self.choose();
        self.read_msc();
        self.collect_audio(out);
        self.frames += 1;
        if self.frames >= REPORT_FRAMES {
            self.frames = 0;
            self.report(out);
            if self.unlocked_frames >= REDETECT_FRAMES {
                self.forget_mode();
            }
        }
    }

    /// Shows the last symbol of each frame: every carrier of one symbol, a few thousand points
    /// a second, enough to read the DQPSK without flooding the scope.
    fn tap_symbols(&mut self, out: &mut ChannelOutputs) {
        if !out.symbols.wanted() {
            return;
        }
        self.points.clear();
        self.points.extend(self.demod.points());
        let carrier_symbols =
            self.mode.carriers() as f64 * INPUT_RATE_HZ / self.mode.symbol() as f64;
        out.symbols.carriers(
            &self.points,
            &self.dqpsk,
            carrier_symbols,
            f64::from(self.frequency_error_hz),
        );
    }

    fn lose_signal(&mut self, out: &mut ChannelOutputs) {
        self.fic.reset();
        self.selection = None;
        self.stop_audio();
        self.snr_db = 0.0;
        self.frequency_error_hz = 0.0;
        self.report(out);
        self.tracker.forget();
        self.forget_mode();
    }

    fn report(&mut self, out: &mut ChannelOutputs) {
        let quality = self.fic.quality();
        self.locked = quality >= LOCK_QUALITY;
        self.unlocked_frames = if self.locked {
            0
        } else {
            self.unlocked_frames.saturating_add(REPORT_FRAMES)
        };
        let selected = self
            .selection
            .as_ref()
            .and_then(|selection| self.ensemble.service(selection.service));
        let text = self.last_format.map(|format| {
            let rates = if format.spectral_band_replication {
                format!(
                    "{}→{} kHz",
                    format.core_rate_hz() / 1_000,
                    format.output_rate_hz() / 1_000
                )
            } else {
                format!("{} kHz", format.output_rate_hz() / 1_000)
            };
            format!("{} {rates} {}ch", format.codec(), format.channels())
        });
        publish_status(
            out,
            &BroadcastStatus {
                dynamic_label: self.data.dynamic_label.clone(),
                data_groups_ok: self.data.groups,
                data_groups_bad: self.data.errors,
                data_error: self.data.error.clone(),
                locked: self.locked,
                snr_db: self.snr_db,
                frequency_error_hz: self.frequency_error_hz,
                audio_frames_ok: self.audio.frames_ok.saturating_add(self.media.audio_frames),
                audio_frames_bad: self
                    .audio
                    .frames_bad
                    .saturating_add(self.media.audio_errors)
                    .saturating_add(self.pacer.dropped_frames),
                audio_error: self
                    .audio
                    .error
                    .map(str::to_owned)
                    .or_else(|| self.media.audio_error.clone())
                    .or_else(|| {
                        (self.pacer.dropped_frames > 0).then(|| "Audio buffer overflow".to_owned())
                    }),
                symbol_rate: self
                    .transmission
                    .map(|_| INPUT_RATE_HZ / self.mode.useful as f64),
                ensemble_id: self.ensemble.id.map(u32::from),
                ensemble_label: self.ensemble.label.and_then(|label| label.text()),
                service_id: selected.map(|service| service.id),
                label: selected
                    .and_then(|service| service.label)
                    .and_then(|label| label.text()),
                bitrate_kbps: self
                    .selection
                    .as_ref()
                    .map(|selection| u32::from(selection.subchannel.bitrate_kbps)),
                bit_error_rate: None,
                text,
                frames_ok: self.fic.blocks_ok,
                frames_bad: self.fic.blocks_bad,
                services: self.services(),
                ..BroadcastStatus::default()
            }
            .with_system(self.system())
            .with_transmission_mode(
                self.transmission
                    .filter(|mode| *mode != DabTransmissionMode::Auto),
            ),
            "service_id",
            &mut self.ledger,
        );
    }
}

impl NativeChannel for DabChannel {
    fn descriptor() -> &'static ChannelDescriptor {
        &DESCRIPTOR
    }
    fn new(ctx: ChannelCtx, settings: ChannelSettings) -> Result<Self, ChannelError> {
        check_input_rate(ctx, &DESCRIPTOR)?;
        let params = params(&settings)?;
        let automatic = params.transmission_mode == DabTransmissionMode::Auto;
        let transmission = (!automatic).then_some(params.transmission_mode);
        let mode = Mode::new(params.transmission_mode.into());
        Ok(Self {
            params,
            transmission,
            active: params.transmission_mode,
            spares: if automatic {
                TRANSMISSION_MODES.map(Chain::new).into()
            } else {
                Vec::new()
            },
            mode,
            sync: transmission
                .map_or_else(FrameSync::any_mode, |mode| FrameSync::for_mode(mode.into())),
            demod: SymbolDemod::for_mode(params.transmission_mode.into()),
            probe: PrsProbe::for_mode(params.transmission_mode),
            tracker: Tracker::default(),
            fic: FicDecoder::for_mode(params.transmission_mode),
            ensemble: Ensemble::default(),
            pending: Vec::with_capacity(PENDING),
            origin: 0,
            search: None,
            window: vec![Complex::new(0.0, 0.0); mode.useful],
            mixer: Nco::new(0.0, 1.0),
            aligner: Aligner::default(),
            symbols: Vec::with_capacity(LONGEST.symbols * LONGEST.symbol_bits()),
            fibs: Vec::with_capacity(FRAME_FIBS),
            logical: Vec::with_capacity(LOGICAL_BYTES),
            selection: None,
            decoder: SubChannelDecoder::holding(),
            assembler: SuperframeAssembler::holding(LOGICAL_BYTES),
            audio: LayerTwoAudio::new().map_err(ChannelError::InvalidSettings)?,
            media: Media::new()?,
            playout: plus::Playout::default(),
            data: ServiceData::new()?,
            pacer: Pacer::new(INPUT_RATE_HZ),
            ledger: LossLedger::default(),
            frames: 0,
            frequency_error_hz: 0.0,
            snr_db: 0.0,
            superframes: 0,
            units: 0,
            last_format: None,
            locked: false,
            samples_without_frame: 0,
            unlocked_frames: 0,
            dqpsk: tables::psk_rotated(4, std::f64::consts::FRAC_PI_4)
                .map_err(|error| ChannelError::InvalidSettings(error.to_string()))?,
            points: Vec::with_capacity(LONGEST.carriers()),
        })
    }
}

impl Channel for DabChannel {
    fn apply(
        &mut self,
        settings: ChannelSettings,
        _out: &mut ChannelOutputs,
    ) -> Result<(), ChannelError> {
        let wanted = params(&settings)?;
        if wanted.transmission_mode != self.params.transmission_mode {
            *self = Self::new(ChannelCtx::at(INPUT_RATE_HZ), settings)?;
            return Ok(());
        }
        let changed =
            wanted.service_id != self.params.service_id || wanted.mode != self.params.mode;
        self.params = wanted;
        if changed {
            self.selection = None;
            self.stop_audio();
        }
        Ok(())
    }

    fn process(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs) {
        let mut at = 0;
        while let Some(&sample) = iq.get(at) {
            let quiet = self.quiet_samples().min(iq.len() - at);
            if quiet > 0 {
                at += self.absorb(&iq[at..at + quiet], out);
            } else {
                self.step(sample, out);
                at += 1;
            }
        }
        self.collect_audio(out);
        self.pacer.release(iq.len(), out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdrmm_wire::{BroadcastData, DecoderEvent};
    use sdrmm_wire::{ChannelParams, SettingChoice};

    use sdrmm_decoder::AUDIO_RATE;
    use sdrmm_decoder::broadcast::latest_status;

    use crate::{
        dab::superframe::{AudioFormat, FRAMES},
        synth,
    };
    use sdrmm_decoder_test_support::realtime_budget;

    const FRAME: usize = Mode::new(TransmissionMode::I).frame();

    fn dab_params(service_id: Option<u32>) -> DabParams {
        DabParams {
            mode: DabMode::Auto,
            service_id,
            ..DabParams::default()
        }
    }

    fn settings_of(params: DabParams) -> ChannelSettings {
        ChannelSettings {
            frequency_hz: 0.0,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::of(&params).expect("dab settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        }
    }

    fn settings(service_id: Option<u32>) -> ChannelSettings {
        settings_of(dab_params(service_id))
    }

    fn channel(service_id: Option<u32>) -> DabChannel {
        DabChannel::new(ChannelCtx::at(INPUT_RATE_HZ), settings(service_id))
            .expect("a DAB channel at the descriptor rate")
    }

    fn automatic(service_id: Option<u32>) -> DabChannel {
        let settings = settings_of(DabParams {
            transmission_mode: DabTransmissionMode::Auto,
            ..dab_params(service_id)
        });
        DabChannel::new(ChannelCtx::at(INPUT_RATE_HZ), settings).expect("an automatic DAB channel")
    }

    fn run(channel: &mut DabChannel, iq: &[Complex<f32>]) -> ChannelOutputs {
        let mut out = ChannelOutputs::default();
        for block in iq.chunks(16_384) {
            channel.process(block, &mut out);
        }
        out
    }

    fn assert_audio(channel: &mut DabChannel, out: &mut ChannelOutputs) {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while channel.media.audio_frames == 0 && std::time::Instant::now() < until {
            channel.media.drain(out);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(
            channel.media.audio_frames > 0,
            "{:?}",
            channel.media.audio_error
        );
    }

    fn cif_frames(transmission: DabTransmissionMode, cifs: usize) -> usize {
        cifs / Mode::new(transmission.into()).cifs
    }

    fn status(out: &ChannelOutputs) -> BroadcastStatus {
        latest_status(out).expect("a broadcast status")
    }

    #[test]
    fn a_generated_ensemble_locks_and_names_its_services() {
        let iq = synth::dab::ensemble(12).expect("a synthetic signal");
        let mut channel = channel(None);
        let mut out = ChannelOutputs::default();
        for block in iq.chunks(16_384) {
            channel.process(block, &mut out);
        }
        let status = status(&out);
        assert!(status.locked, "{status:?}");
        assert_eq!(status.ensemble_label.as_deref(), Some("SDRmm test"));
        assert_eq!(status.ensemble_id, Some(0x10CD));
        assert_eq!(status.services.len(), 2);
        assert_eq!(status.services[0].label, "Rust FM");
        assert_eq!(status.services[1].label, "Rust Talk");
        assert!(status.frequency_error_hz.abs() < 5.0);
    }

    #[test]
    fn a_dab_plus_unit_that_cannot_play_keeps_its_place_in_the_timeline() {
        let format = AudioFormat {
            sample_rate_hz: 48_000,
            spectral_band_replication: false,
            parametric_stereo: false,
            stereo_core: false,
            surround: 0,
        };
        let units = sdrmm_media::length_prefixed(include_bytes!(
            "../../../../fixtures/broadcast_audio/dab_lc_mono_48k.aus"
        ));
        let played = |broken: bool| {
            let mut media = Media::new().expect("worker");
            let playout = plus::Playout::default();
            for (index, unit) in units[..12].iter().enumerate() {
                if broken && index == 6 {
                    playout.unit(&[1; 8_001], format, &mut media);
                }
                playout.unit(unit, format, &mut media);
            }
            let mut out = ChannelOutputs::default();
            for _ in 0..2000 {
                media.drain(&mut out);
                if media.audio_frames >= 12 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            assert_eq!(media.audio_frames, 12, "{:?}", media.audio_error);
            out.audio_pcm.len()
        };
        assert_eq!(played(true), played(false) + 960 * 2);
    }

    #[test]
    fn the_scope_sees_four_tight_dqpsk_clusters() {
        let iq = synth::dab::ensemble(12).expect("a synthetic signal");
        let mut channel = channel(None);
        let mut out = ChannelOutputs::default();
        out.symbols.set_wanted(true);
        for block in iq.chunks(16_384) {
            channel.process(block, &mut out);
        }
        let tap = &out.symbols;
        assert_eq!(tap.plane, Some(sdrmm_wire::SymbolPlane::Carriers));
        assert_eq!(tap.reference.len(), 8);
        assert!(
            tap.symbols.len() >= 2 * 1536,
            "{} values",
            tap.symbols.len()
        );
        assert!(tap.evm < 0.1, "EVM {}", tap.evm);
        assert!((tap.symbol_rate - 1_536.0 * INPUT_RATE_HZ / 2_552.0).abs() < 1.0);
    }

    #[test]
    fn the_selected_service_yields_dab_plus_access_units() {
        let iq = synth::dab::ensemble(40).expect("a synthetic signal");
        let mut channel = channel(Some(synth::dab::MUSIC_SERVICE));
        let mut out = ChannelOutputs::default();
        for block in iq.chunks(16_384) {
            channel.process(block, &mut out);
        }
        let status = status(&out);
        assert!(status.locked, "{status:?}");
        assert_eq!(status.system, "dab_plus");
        assert_eq!(status.system_label, "DAB+");
        assert_eq!(status.service_id, Some(synth::dab::MUSIC_SERVICE));
        assert_eq!(status.label.as_deref(), Some("Rust FM"));
        assert_eq!(status.bitrate_kbps, Some(96));
        assert!(channel.superframes > 0, "no superframe was assembled");
        assert!(channel.units >= 3 * channel.superframes);
        let format = channel.last_format.expect("an audio format");
        assert_eq!(format.codec(), "HE-AAC");
        assert_eq!(format.output_rate_hz(), 48_000);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while channel.media.audio_frames == 0 && std::time::Instant::now() < until {
            channel.media.drain(&mut out);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(
            channel.media.audio_frames > 0,
            "{:?}",
            channel.media.audio_error
        );
        assert_eq!(
            channel.media.audio_errors, 0,
            "{:?}",
            channel.media.audio_error
        );
        let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while (channel.data.dynamic_label.is_none()
            || !out.events.iter().any(DecoderEvent::is::<BroadcastData>))
            && std::time::Instant::now() < until
        {
            channel.data.drain(&mut out);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(channel.data.dynamic_label.as_deref(), Some("SDRmm live"));
        assert!(
            out.events
                .iter()
                .filter_map(DecoderEvent::read::<BroadcastData>)
                .any(|data| data.name == "slide.png"
                    && data.bytes
                        == include_bytes!("../../../../fixtures/broadcast_audio/slideshow.png")),
            "{:?}",
            channel.data.error
        );
        assert!(out.audio_pcm.iter().any(|sample| sample.abs() > 0.01));
    }

    #[test]
    fn a_missed_frame_costs_at_most_one_superframe() {
        let superframes = |iq: &[Complex<f32>]| {
            let mut channel = channel(Some(synth::dab::MUSIC_SERVICE));
            run(&mut channel, iq);
            assert!(channel.selection.is_some());
            channel.superframes
        };
        let mut iq = synth::dab::ensemble(30).expect("a synthetic signal");
        let clean = superframes(&iq);
        iq[15 * FRAME..16 * FRAME].fill(Complex::new(0.0, 0.0));
        let faded = superframes(&iq);
        assert!(faded + 1 >= clean, "{faded} of {clean} superframes");
    }

    #[test]
    fn frames_missed_for_good_start_the_interleaver_over() {
        let mut channel = channel(Some(synth::dab::MUSIC_SERVICE));
        run(
            &mut channel,
            &synth::dab::ensemble(12).expect("a synthetic signal"),
        );
        assert!(channel.superframes > 0);
        channel.tracker.forget();
        channel.lose_frame();
        let protection = channel
            .selection
            .expect("a selection")
            .subchannel
            .protection;
        let fragment = vec![ERASURE; protection.coded_bits()];
        assert_eq!(
            channel.decoder.frame(&fragment, &mut channel.logical),
            Fragment::Filling
        );
    }

    #[test]
    fn zero_padded_superframes_decode_from_every_joining_phase() {
        let iq = synth::dab::ensemble_zero_padded(36).expect("a synthetic signal");
        for skip in 0..FRAMES {
            let mut channel = channel(Some(synth::dab::MUSIC_SERVICE));
            run(&mut channel, &iq[skip * FRAME..]);
            assert!(
                channel.superframes as usize >= (36 - skip) * 4 / FRAMES - 6,
                "joined {skip} frames in: {} superframes",
                channel.superframes
            );
            assert_eq!(channel.units, 6 * channel.superframes);
        }
    }

    #[test]
    fn all_transmission_modes_decode_fic_and_msc_independently_of_input_blocks() {
        use crate::dab::{
            DabTransmissionMode::I, DabTransmissionMode::Ii, DabTransmissionMode::Iii,
            DabTransmissionMode::Iv,
        };
        for mode in [I, Ii, Iii, Iv] {
            let iq = synth::dab::ensemble_for_mode(mode, 40).expect("a synthetic signal");
            let mut reference = None;
            for block_size in [997, 16384, iq.len()] {
                let mut channel = channel(Some(synth::dab::MUSIC_SERVICE));
                let settings = settings_of(DabParams {
                    transmission_mode: mode,
                    ..dab_params(Some(synth::dab::MUSIC_SERVICE))
                });
                channel
                    .apply(settings, &mut ChannelOutputs::default())
                    .expect("mode change");
                let mut out = ChannelOutputs::default();
                for block in iq.chunks(block_size) {
                    channel.process(block, &mut out);
                }
                let status = status(&out);
                assert!(status.locked, "{mode:?}: {status:?}");
                assert_eq!(status.ensemble_id, Some(0x10CD));
                assert_eq!(status.services.len(), 2);
                assert!(channel.superframes > 0, "{mode:?}: no MSC superframe");
                assert_eq!(
                    status.symbol_rate,
                    Some(INPUT_RATE_HZ / channel.mode.useful as f64)
                );
                let counts = (channel.fic.blocks_ok, channel.superframes, channel.units);
                assert_eq!(
                    counts.0,
                    39 * channel.mode.cifs as u32 * channel.mode.fibs_per_block as u32
                );
                if let Some(expected) = reference {
                    assert_eq!(counts, expected, "{mode:?}, block {block_size}");
                }
                reference = Some(counts);
                assert!(channel.pending.len() <= 2 * channel.mode.frame());
            }
        }
    }

    #[test]
    fn changing_transmission_mode_discards_old_ensemble_and_interleaver_state() {
        let mut channel = channel(None);
        let mut out = ChannelOutputs::default();
        channel.process(
            &synth::dab::ensemble(6).expect("a synthetic signal"),
            &mut out,
        );
        assert!(status(&out).locked);
        let settings = settings_of(DabParams {
            transmission_mode: crate::dab::DabTransmissionMode::Iii,
            ..dab_params(None)
        });
        channel
            .apply(settings, &mut ChannelOutputs::default())
            .expect("mode change");
        assert!(channel.ensemble.services.is_empty());
        assert_eq!(channel.fic.blocks_ok, 0);
        assert!(channel.selection.is_none());
        out.reset();
        channel.process(
            &synth::dab::ensemble_for_mode(crate::dab::DabTransmissionMode::Iii, 11)
                .expect("a synthetic signal"),
            &mut out,
        );
        assert!(status(&out).locked);
        assert_eq!(status(&out).symbol_rate, Some(8000.0));
    }

    fn frozen() -> [(DabTransmissionMode, Vec<Complex<f32>>); 3] {
        use crate::dab::{
            DabTransmissionMode::Ii, DabTransmissionMode::Iii, DabTransmissionMode::Iv,
        };
        [
            (
                Ii,
                &include_bytes!("../../../../fixtures/dab/mode_ii_reference_2m048.sigmf-data")[..],
            ),
            (
                Iii,
                &include_bytes!("../../../../fixtures/dab/mode_iii_reference_2m048.sigmf-data")[..],
            ),
            (
                Iv,
                &include_bytes!("../../../../fixtures/dab/mode_iv_reference_2m048.sigmf-data")[..],
            ),
        ]
        .map(|(mode, bytes)| {
            let frame: Vec<Complex<f32>> = bytes
                .as_chunks::<8>()
                .0
                .iter()
                .map(|sample| {
                    Complex::new(
                        f32::from_le_bytes(sample[..4].try_into().expect("I")),
                        f32::from_le_bytes(sample[4..].try_into().expect("Q")),
                    )
                })
                .collect();
            (mode, frame.repeat(7))
        })
    }

    fn assert_reference_ensemble(mode: DabTransmissionMode, status: &BroadcastStatus) {
        assert!(status.locked, "{mode:?}: {status:?}");
        assert_eq!(status.ensemble_id, Some(0x4a2c));
        assert_eq!(status.ensemble_label.as_deref(), Some("Reference DAB"));
        assert_eq!(status.service_id, Some(0xc201));
        assert_eq!(status.label.as_deref(), Some("Reference audio"));
        assert_eq!(status.bitrate_kbps, Some(96));
        assert_eq!(status.frames_bad, 0);
    }

    #[test]
    fn frozen_independent_waveforms_decode_the_expected_ensemble() {
        for (mode, iq) in frozen() {
            let mut channel = channel(None);
            let settings = settings_of(DabParams {
                transmission_mode: mode,
                ..dab_params(None)
            });
            channel
                .apply(settings, &mut ChannelOutputs::default())
                .expect("mode change");
            let mut out = ChannelOutputs::default();
            for block in iq.chunks(1009) {
                channel.process(block, &mut out);
            }
            assert_reference_ensemble(mode, &status(&out));
        }
    }

    #[test]
    fn frozen_waveforms_off_frequency_are_detected_and_decoded() {
        for ((mode, iq), offset_hz) in frozen().into_iter().zip([-27_310.0, 24_480.0, 31_905.0]) {
            let mut channel = automatic(None);
            let out = run(
                &mut channel,
                &sdrmm_decoder_test_support::frequency_shift(&iq, offset_hz, INPUT_RATE_HZ),
            );
            let status = status(&out);
            assert_reference_ensemble(mode, &status);
            assert_eq!(
                status.transmission_mode_label.as_deref(),
                Some(mode.choice_label())
            );
            assert!(
                (f64::from(status.frequency_error_hz) - offset_hz).abs() < 2.0,
                "{mode:?}: {} Hz for {offset_hz} Hz",
                status.frequency_error_hz
            );
        }
    }

    #[test]
    fn a_subchannel_size_that_disagrees_with_its_profile_is_rejected_and_reported() {
        let mut channel = channel(Some(synth::dab::MUSIC_SERVICE));
        let mut out = ChannelOutputs::default();
        channel.process(
            &synth::dab::ensemble(20).expect("a synthetic signal"),
            &mut out,
        );
        assert!(status(&out).locked);
        assert_eq!(out.losses().rejected(), 0);
        channel
            .selection
            .as_mut()
            .expect("a selection")
            .subchannel
            .size_cu += 1;
        channel.read_msc();
        out.reset();
        channel.report(&mut out);
        assert!(out.losses().rejected() > 0);
        let error = status(&out).audio_error.expect("an audio error");
        assert!(error.contains("sub-channel fragment"), "{error}");
    }

    #[test]
    fn classic_dab_generation_selects_layer_two_and_produces_audio() {
        let mut channel = channel(None);
        let settings = settings_of(DabParams {
            mode: DabMode::Dab,
            ..dab_params(None)
        });
        channel
            .apply(settings, &mut ChannelOutputs::default())
            .expect("classic generation");
        let mut out = ChannelOutputs::default();
        for block in synth::dab::ensemble(18)
            .expect("a synthetic signal")
            .chunks(16384)
        {
            channel.process(block, &mut out);
        }
        let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while channel.audio.frames_ok == 0 && std::time::Instant::now() < until {
            if channel.audio.drain(&mut out.audio_pcm) {
                out.audio_rate = AUDIO_RATE;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(
            channel.selection.as_ref().expect("selection").service,
            synth::dab::TALK_SERVICE
        );
        assert!(channel.audio.frames_ok > 0, "{:?}", channel.audio.error);
        assert!(out.audio_pcm.iter().any(|value| value.abs() > 0.05));
        assert_eq!(out.audio_rate, 48000);
        assert!(
            out.audio_pcm
                .as_chunks::<2>()
                .0
                .iter()
                .all(|pair| pair[0] == pair[1])
        );
    }

    #[test]
    fn an_ensemble_at_the_coverage_edge_still_locks_and_reports_its_carrier_to_noise() {
        for (snr_db, floor_db) in [(20.0f32, 17.0f32), (12.0, 9.0), (8.0, 5.0)] {
            let iq = sdrmm_decoder_test_support::at_snr(
                &synth::dab::ensemble(20).expect("a synthetic signal"),
                snr_db,
                7,
            );
            let mut channel = channel(None);
            let mut out = ChannelOutputs::default();
            for block in iq.chunks(16_384) {
                channel.process(block, &mut out);
            }
            let status = status(&out);
            assert!(status.locked, "{snr_db} dB: {status:?}");
            assert_eq!(status.ensemble_label.as_deref(), Some("SDRmm test"));
            assert!(
                (floor_db..=snr_db + 1.0).contains(&status.snr_db),
                "{snr_db} dB in, {} dB reported",
                status.snr_db
            );
        }
    }

    #[test]
    fn an_echo_inside_the_guard_interval_does_not_read_as_noise() {
        const ECHO: usize = 200;
        let clean = synth::dab::ensemble(20).expect("a synthetic signal");
        let mut echoed = clean.clone();
        for index in ECHO..echoed.len() {
            echoed[index] += clean[index - ECHO] * 0.7;
        }
        let mut channel = channel(None);
        let mut out = ChannelOutputs::default();
        for block in echoed.chunks(16_384) {
            channel.process(block, &mut out);
        }
        let status = status(&out);
        assert!(status.locked, "{status:?}");
        assert_eq!(status.frames_bad, 0, "{status:?}");
        assert!(status.snr_db > 25.0, "echo read as {} dB", status.snr_db);
    }

    #[test]
    fn losing_the_carrier_clears_lock_and_pending_audio() {
        let mut channel = channel(None);
        let mut out = ChannelOutputs::default();
        channel.process(
            &synth::dab::ensemble(7).expect("a synthetic signal"),
            &mut out,
        );
        assert!(status(&out).locked);
        out.reset();
        channel.process(&vec![Complex::new(0.0, 0.0); 5 * FRAME], &mut out);
        assert!(!status(&out).locked);
        assert!(channel.selection.is_none());
        channel.process(
            &synth::dab::ensemble(8).expect("a synthetic signal"),
            &mut out,
        );
        assert!(status(&out).locked);
    }

    #[test]
    fn packet_mode_mot_crosses_fec_and_the_msc() {
        let mut channel = channel(Some(synth::dab::DATA_SERVICE));
        let iq = synth::dab::ensemble_with_data(crate::dab::DabTransmissionMode::I, 24)
            .expect("a synthetic signal");
        let mut out = ChannelOutputs::default();
        for block in iq.chunks(16384) {
            channel.process(block, &mut out);
        }
        let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !out.events.iter().any(DecoderEvent::is::<BroadcastData>)
            && std::time::Instant::now() < until
        {
            channel.data.drain(&mut out);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let object = out
            .events
            .iter()
            .find_map(DecoderEvent::read::<BroadcastData>)
            .expect("MOT object");
        assert_eq!(
            object.bytes,
            include_bytes!("../../../../fixtures/broadcast_audio/slideshow.png")
        );
        assert_eq!(object.media_type, "image/png");
        assert!(out.audio_pcm.is_empty());
    }

    #[test]
    fn noise_never_reports_a_lock() {
        let iq = sdrmm_decoder_test_support::complex_noise(0x51ed_270b, 1.0, 3 * FRAME);
        let mut channel = channel(None);
        let mut out = ChannelOutputs::default();
        for block in iq.chunks(4_096) {
            out.reset();
            channel.process(block, &mut out);
            assert!(!latest_status(&out).is_some_and(|status| status.locked));
        }
    }

    #[test]
    fn decoding_keeps_ahead_of_the_channel_rate() {
        let iq = synth::dab::ensemble(11).expect("a synthetic signal");
        let mut channel = channel(None);
        let mut out = ChannelOutputs::default();
        let started = std::time::Instant::now();
        for block in iq.chunks(16_384) {
            out.reset();
            channel.process(block, &mut out);
        }
        let elapsed = started.elapsed().as_secs_f64();
        let seconds = iq.len() as f64 / INPUT_RATE_HZ;
        assert!(
            elapsed < realtime_budget(seconds),
            "{seconds:.2} s of DAB took {elapsed:.2} s"
        );
    }

    fn with_noise(clean: &[Complex<f32>], snr_db: f64) -> Vec<Complex<f32>> {
        sdrmm_decoder_test_support::at_snr_in(
            clean,
            snr_db,
            BANDWIDTH_HZ / INPUT_RATE_HZ,
            0x7777_1234,
        )
    }

    #[test]
    fn an_ensemble_six_db_above_the_noise_decodes_its_audio() {
        let iq = with_noise(&synth::dab::ensemble(40).expect("a synthetic signal"), 6.0);
        let mut channel = channel(Some(synth::dab::MUSIC_SERVICE));
        let mut out = ChannelOutputs::default();
        for block in iq.chunks(16_384) {
            channel.process(block, &mut out);
        }
        assert!(status(&out).locked);
        assert!(
            channel.superframes >= 25,
            "{} superframes",
            channel.superframes
        );
    }

    fn audio_frames_delivered(iq: &[Complex<f32>]) -> (usize, u32) {
        let mut channel = channel(Some(synth::dab::MUSIC_SERVICE));
        let mut out = ChannelOutputs::default();
        let mut played = 0usize;
        for block in iq.chunks(2048) {
            channel.process(block, &mut out);
            played += out.audio_pcm.len() / 2;
            out.reset();
            std::thread::sleep(std::time::Duration::from_micros(150));
        }
        for _ in 0..200 {
            channel.collect_audio(&mut out);
            played += out.audio_pcm.len() / 2;
            out.reset();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert_eq!(channel.pacer.dropped_frames, 0);
        (
            played + channel.pacer.buffered(),
            channel.media.audio_errors,
        )
    }

    #[test]
    fn access_units_lost_to_noise_leave_a_gap_of_their_own_length() {
        let clean = synth::dab::ensemble(40).expect("a synthetic signal");
        let (whole, _) = audio_frames_delivered(&clean);
        let (damaged, errors) = audio_frames_delivered(&with_noise(&clean, 4.5));
        assert!(errors > 0, "no access unit was lost");
        assert!(
            damaged * 10 >= whole * 9,
            "{damaged} of {whole} frames after {errors} errors"
        );
    }

    #[test]
    fn every_mode_is_detected_and_decoded_through_a_large_tuner_offset() {
        use crate::dab::{
            DabTransmissionMode::I, DabTransmissionMode::Ii, DabTransmissionMode::Iii,
            DabTransmissionMode::Iv,
        };
        for (transmission, offset_hz) in [
            (I, -31_234.5),
            (Ii, 29_876.0),
            (Iii, -30_150.0),
            (Iv, 28_420.0),
        ] {
            let clean = synth::dab::ensemble_for_mode(transmission, cif_frames(transmission, 40))
                .expect("a synthetic signal");
            let iq = sdrmm_decoder_test_support::frequency_shift(&clean, offset_hz, INPUT_RATE_HZ);
            let mut channel = automatic(Some(synth::dab::MUSIC_SERVICE));
            let mut out = run(&mut channel, &iq);
            let status = status(&out);
            assert!(status.locked, "{transmission:?}: {status:?}");
            assert_eq!(
                status.transmission_mode_label.as_deref(),
                Some(transmission.choice_label())
            );
            assert_eq!(status.frames_bad, 0, "{transmission:?}");
            assert!(
                (f64::from(status.frequency_error_hz) - offset_hz).abs() < 2.0,
                "{transmission:?}: {} Hz for {offset_hz} Hz",
                status.frequency_error_hz
            );
            assert!(channel.superframes > 0, "{transmission:?}");
            assert_audio(&mut channel, &mut out);
        }
    }

    #[test]
    fn every_mode_survives_clock_drift_echoes_doppler_and_noise() {
        use crate::dab::{
            DabTransmissionMode::I, DabTransmissionMode::Ii, DabTransmissionMode::Iii,
            DabTransmissionMode::Iv,
        };
        for (transmission, offset_hz, ppm, doppler_hz) in [
            (I, 12_345.0, 100.0, 20.0),
            (Ii, -25_432.0, -100.0, 120.0),
            (Iii, 21_098.0, 100.0, 200.0),
            (Iv, -18_765.0, -100.0, 60.0),
        ] {
            let mode = Mode::new(transmission.into());
            let clean = synth::dab::ensemble_for_mode(transmission, cif_frames(transmission, 48))
                .expect("a synthetic signal");
            let echoes = sdrmm_decoder_test_support::multipath(
                &clean,
                &[
                    (0, 1.0, 0.0),
                    (mode.guard / 4, 0.5, doppler_hz),
                    (mode.guard / 2, 0.3, -doppler_hz),
                ],
                INPUT_RATE_HZ,
            );
            let drifted = sdrmm_decoder_test_support::sample_clock_offset(&echoes, ppm);
            let shifted =
                sdrmm_decoder_test_support::frequency_shift(&drifted, offset_hz, INPUT_RATE_HZ);
            let iq = sdrmm_decoder_test_support::at_snr(&shifted, 15.0, 11);
            let mut channel = automatic(Some(synth::dab::MUSIC_SERVICE));
            let mut out = run(&mut channel, &iq);
            let status = status(&out);
            assert!(status.locked, "{transmission:?}: {status:?}");
            assert_eq!(
                status.transmission_mode_label.as_deref(),
                Some(transmission.choice_label())
            );
            assert!(
                (f64::from(status.frequency_error_hz) - offset_hz).abs()
                    < 0.05 * INPUT_RATE_HZ / mode.useful as f64,
                "{transmission:?}: {} Hz for {offset_hz} Hz",
                status.frequency_error_hz
            );
            assert!(
                (channel.tracker.drift * 1e6 - ppm).abs() < 10.0,
                "{transmission:?}: {} ppm for {ppm} ppm",
                channel.tracker.drift * 1e6
            );
            assert!(
                status.frames_bad * 20 <= status.frames_ok,
                "{transmission:?}: {status:?}"
            );
            assert!(channel.superframes > 0, "{transmission:?}");
            assert_audio(&mut channel, &mut out);
        }
    }

    #[test]
    fn short_null_symbols_keep_frame_sync_at_low_snr() {
        use crate::dab::{DabTransmissionMode::Ii, DabTransmissionMode::Iii};
        for transmission in [Ii, Iii] {
            let mode = Mode::new(transmission.into());
            let frames = 40;
            let clean =
                synth::dab::ensemble_for_mode(transmission, frames).expect("a synthetic signal");
            let shifted =
                sdrmm_decoder_test_support::frequency_shift(&clean, -9_870.0, INPUT_RATE_HZ);
            let iq = sdrmm_decoder_test_support::at_snr(&shifted, 5.0, 23);
            let mut channel = automatic(None);
            let out = run(&mut channel, &iq);
            let status = status(&out);
            assert!(status.locked, "{transmission:?}: {status:?}");
            assert_eq!(
                status.transmission_mode_label.as_deref(),
                Some(transmission.choice_label())
            );
            assert_eq!(status.ensemble_label.as_deref(), Some("SDRmm test"));
            let blocks = channel.fic.blocks_ok + channel.fic.blocks_bad;
            assert!(
                blocks >= ((frames - 3) * mode.cifs * mode.fibs_per_block) as u32,
                "{transmission:?}: {blocks} FIBs"
            );
        }
    }

    #[test]
    fn automatic_mode_follows_a_retune_to_another_mode() {
        use crate::dab::{DabTransmissionMode::Ii, DabTransmissionMode::Iii};
        let mut channel = automatic(None);
        let out = run(
            &mut channel,
            &synth::dab::ensemble_for_mode(Ii, 8).expect("a synthetic signal"),
        );
        assert_eq!(
            status(&out).transmission_mode_label.as_deref(),
            Some(Ii.choice_label())
        );
        sdrmm_decoder_test_support::retune(&mut channel, &mut ChannelOutputs::default(), || {
            automatic(None)
        });
        let out = run(
            &mut channel,
            &synth::dab::ensemble_for_mode(Iii, 8).expect("a synthetic signal"),
        );
        let status = status(&out);
        assert!(status.locked, "{status:?}");
        assert_eq!(
            status.transmission_mode_label.as_deref(),
            Some(Iii.choice_label())
        );
        assert_eq!(status.transmission_mode.as_deref(), Some("iii"));
        assert_eq!(status.symbol_rate, Some(8000.0));
    }
}
