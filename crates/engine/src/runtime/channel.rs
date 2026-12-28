use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc,
    },
};

use num_complex::Complex;
use sdrmm_decoder::if_stage::IfStage;
use sdrmm_decoder::{
    AUDIO_RATE, Channel, ChannelError, ChannelFilter, ChannelOutputs, DecodedImage, Mark, Retune,
};
use sdrmm_dsp::{LevelMeter, NoiseBlanker, Squelch};
use sdrmm_wire::{ChannelSettings, ChannelStatus, DecoderEvent, PositionFix};
use tokio::sync::broadcast;

use super::{downconvert::Downconverter, dsp_block_len};
use crate::{
    Doppler,
    audio::PcmBlock,
    audio_recording::AudioTaps,
    doppler::DOPPLER_RAMP_S,
    iq::IqBlock,
    network_export::NetworkExportTap,
    publishing::channel::{
        ChannelPublisher, IQ_WANTED, SYMBOLS_WANTED, VIDEO_WANTED, block_outputs, decoder_ctx,
        iq_capacity,
    },
    recording::RecorderTap,
    symbols::SymbolBlock,
    video::VideoPacket,
};

const SQUELCH_HYSTERESIS_DB: f32 = 2.0;
const SQUELCH_HOLD_S: f32 = 0.1;

pub(crate) struct RawDecoded {
    pub(crate) node: Option<Arc<str>>,
    pub(crate) device_set: u32,
    pub(crate) channel: u32,
    pub(crate) freq_hz: f64,
    pub(crate) out: Decoded,
}

/// What a channel hands the decoded pump: an event for the logs, or a status for its face.
pub(crate) enum Decoded {
    Event(DecoderEvent),
    Status(ChannelStatus),
}

pub(crate) struct RawImage {
    pub(crate) device_set: u32,
    pub(crate) channel: u32,
    pub(crate) freq_hz: f64,
    pub(crate) image: DecodedImage,
}

#[derive(Clone)]
pub(crate) struct DecodedSink {
    tx: mpsc::SyncSender<RawDecoded>,
    image_tx: mpsc::SyncSender<RawImage>,
    dropped: Arc<AtomicU64>,
    node: Option<Arc<str>>,
    device_set: u32,
    channel: u32,
}

impl DecodedSink {
    pub(crate) fn device_set(&self) -> u32 {
        self.device_set
    }

    pub(crate) fn channel(&self) -> u32 {
        self.channel
    }

    pub(crate) fn new(
        tx: mpsc::SyncSender<RawDecoded>,
        image_tx: mpsc::SyncSender<RawImage>,
        dropped: Arc<AtomicU64>,
        node: Option<Arc<str>>,
        (device_set, channel): (u32, u32),
    ) -> Self {
        Self {
            tx,
            image_tx,
            dropped,
            node,
            device_set,
            channel,
        }
    }

    #[cfg(test)]
    pub(crate) fn null() -> Self {
        let (tx, rx) = mpsc::sync_channel(1);
        drop(rx);
        let (image_tx, image_rx) = mpsc::sync_channel(1);
        drop(image_rx);
        Self::new(tx, image_tx, Arc::new(AtomicU64::new(0)), None, (0, 0))
    }

    pub(crate) fn publish(&self, freq_hz: f64, event: DecoderEvent) {
        self.send(freq_hz, Decoded::Event(event));
    }

    pub(crate) fn publish_status(&self, freq_hz: f64, status: ChannelStatus) {
        self.send(freq_hz, Decoded::Status(status));
    }

    fn send(&self, freq_hz: f64, out: Decoded) {
        let record = RawDecoded {
            node: self.node.clone(),
            device_set: self.device_set,
            channel: self.channel,
            freq_hz,
            out,
        };
        if self.tx.try_send(record).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub(crate) fn publish_image(&self, freq_hz: f64, image: DecodedImage) {
        let raw = RawImage {
            device_set: self.device_set,
            channel: self.channel,
            freq_hz,
            image,
        };
        if self.image_tx.try_send(raw).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

#[derive(Clone)]
pub(crate) struct ChannelSinks {
    pub(crate) publication: Arc<crate::metrics::QueueMetrics>,
    pub(crate) pcm_tx: broadcast::Sender<PcmBlock>,
    pub(crate) pcm_pos: Arc<AtomicU64>,
    pub(crate) video_tx: broadcast::Sender<VideoPacket>,
    pub(crate) video_pos: Arc<AtomicU64>,
    pub(crate) iq_tx: broadcast::Sender<IqBlock>,
    pub(crate) symbol_tx: broadcast::Sender<SymbolBlock>,
    pub(crate) level_db: Arc<AtomicU32>,
    pub(crate) peak_db: Arc<AtomicU32>,
    pub(crate) squelch_db: Arc<AtomicU32>,
    pub(crate) audio_open: Arc<AtomicBool>,
    /// Set while another channel carries the same call: the audio goes out as silence.
    pub(crate) hushed: Arc<AtomicBool>,
    pub(crate) shift_hz: Arc<AtomicU64>,
    pub(crate) rejected: Arc<AtomicU32>,
    pub(crate) skipped: Arc<AtomicU32>,
}

pub(crate) struct ChannelHost {
    ddc: Downconverter,
    filter: ChannelFilter,
    squelch: Squelch,
    squelched: bool,
    has_audio: bool,
    audio_rec: Option<AudioTaps>,
    rx: Box<dyn Channel>,
    blanker: Option<NoiseBlanker>,
    if_stage: Option<IfStage>,
    /// The next block's outputs, emptied only once a block is published, so what a retune
    /// between blocks cuts short goes out with the block after it.
    outputs: ChannelOutputs,
    scratch: Vec<Complex<f32>>,
    filtered: Vec<Complex<f32>>,
    pcm_per_input: f64,
    zero_carry: f64,
    audio_channels: u8,
    sinks: ChannelSinks,
    produces_video: bool,
    frequency_hz: f64,
    offset_hz: f64,
    center_hz: f64,
    band_low_hz: f64,
    band_high_hz: f64,
    in_band: bool,
    emits_events: bool,
    gated: Vec<Complex<f32>>,
    publisher: ChannelPublisher,
    baseband_rec: Option<RecorderTap>,
    baseband_export: Option<NetworkExportTap>,
    transmit_feed: Option<crate::transmit::TxFeedTap>,
    baseband_pos: u64,
    input_rate: f64,
    device_rate: f64,
    next_input: Option<u64>,
    /// Swaps the decoder for the spare on the next block: it crashed, the input jumped, or the
    /// radio moved under a decoder that starts fresh.
    renewing: bool,
    retune: Retune,
    /// The decoder has heard nothing since it took over, so a move needs no fresh one.
    untouched: bool,
    crashed: u32,
    gap_baseband: f64,
    gap_audio: f64,
    position: Option<PositionFix>,
    meter: LevelMeter,
    lo_artifact_hz: Option<f64>,
    doppler: Doppler,
    ramp_left: u64,
    captured: Option<std::time::SystemTime>,
}

fn add_count(counter: &AtomicU32, count: u32) {
    if count > 0 {
        let mut current = counter.load(Ordering::Relaxed);
        while let Err(seen) = counter.compare_exchange_weak(
            current,
            current.saturating_add(count),
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            current = seen;
        }
    }
}

/// Whether the radio's window covers everything this channel occupies.
pub(crate) fn reaches(offset_hz: f64, low_hz: f64, high_hz: f64, device_rate: f64) -> bool {
    let nyquist = device_rate / 2.0;
    offset_hz + low_hz >= -nyquist && offset_hz + high_hz <= nyquist
}

/// Whether every signal the decoder reads is FM, whose envelope tells it from noise.
fn constant_envelope(descriptor: &sdrmm_wire::ChannelDescriptor) -> bool {
    let signatures = &descriptor.signatures;
    !signatures.is_empty()
        && signatures
            .iter()
            .all(|signature| signature.modulations == [sdrmm_wire::Modulation::Fm])
}

impl ChannelHost {
    pub(crate) fn build(
        device_rate: f64,
        center_hz: f64,
        settings: &ChannelSettings,
        sinks: ChannelSinks,
        decoded: DecodedSink,
    ) -> Result<Box<Self>, ChannelError> {
        let type_id = settings.params.type_id();
        let descriptor = sdrmm_decoder::descriptor(type_id)
            .ok_or_else(|| ChannelError::UnknownType(type_id.to_owned()))?;
        let input_rate = sdrmm_decoder::input_rate(&settings.params);
        let offset_hz = settings.frequency_hz - center_hz;
        let (band_low_hz, band_high_hz) = sdrmm_decoder::occupied_band(&settings.params);
        let filter = sdrmm_decoder::channel_filter(&settings.params)?;
        let wide_rate = input_rate * filter.decimation() as f64;
        let ddc = Downconverter::new(device_rate, wide_rate, input_rate, offset_hz)
            .map_err(|e| ChannelError::InvalidSettings(e.to_string()))?;
        let rx = sdrmm_decoder::create(decoder_ctx(input_rate, device_rate), settings)?;
        let audio_channels = sdrmm_decoder::audio_channels(&settings.params);
        let decodes = !descriptor.emits.is_empty();
        let emits_events = decodes && rx.needs_gated_input();
        let mut squelch = Squelch::new(
            input_rate,
            settings.squelch.manual_level_db().unwrap_or(0.0),
            SQUELCH_HYSTERESIS_DB,
            SQUELCH_HOLD_S,
        )
        .with_guard_band_at(wide_rate, band_low_hz, band_high_hz);
        if constant_envelope(&descriptor) {
            squelch = squelch.with_constant_envelope();
        }
        squelch.set_auto_margin_db(settings.squelch.auto_margin_db());
        let publisher =
            ChannelPublisher::new(input_rate, device_rate, settings, sinks.clone(), decoded)
                .map_err(|error| {
                    ChannelError::InvalidSettings(format!("start publisher: {error}"))
                })?;
        let block = iq_capacity(input_rate, device_rate);
        let wide_block = iq_capacity(wide_rate, device_rate);
        Ok(Box::new(Self {
            ddc,
            filter,
            squelch,
            squelched: !settings.squelch.is_off(),
            has_audio: descriptor.has_audio,
            audio_rec: None,
            rx,
            blanker: (descriptor.has_audio && settings.blanker.enabled)
                .then(|| NoiseBlanker::new(wide_rate, settings.blanker.threshold)),
            if_stage: IfStage::build(
                &settings.if_filter,
                wide_rate,
                settings.frequency_hz,
                wide_block,
            )?,
            outputs: block_outputs(device_rate, settings),
            scratch: Vec::with_capacity(wide_block),
            filtered: Vec::with_capacity(block),
            pcm_per_input: f64::from(AUDIO_RATE) / input_rate,
            zero_carry: 0.0,
            audio_channels,
            sinks,
            produces_video: descriptor.has_video,
            frequency_hz: settings.frequency_hz,
            offset_hz,
            center_hz,
            band_low_hz,
            band_high_hz,
            in_band: reaches(offset_hz, band_low_hz, band_high_hz, device_rate),
            emits_events,
            gated: Vec::with_capacity(block),
            publisher,
            baseband_rec: None,
            baseband_export: None,
            transmit_feed: None,
            baseband_pos: 0,
            input_rate,
            device_rate,
            next_input: None,
            renewing: false,
            retune: sdrmm_decoder::retune_of(type_id),
            untouched: true,
            crashed: 0,
            gap_baseband: 0.0,
            gap_audio: 0.0,
            position: None,
            meter: LevelMeter::new(input_rate),
            lo_artifact_hz: None,
            doppler: Doppler::default(),
            ramp_left: 0,
            captured: None,
        }))
    }

    pub(super) fn inherit(&mut self, previous: &mut Self) {
        self.follow(previous);
        self.audio_rec = previous.audio_rec.take();
        self.baseband_rec = previous.baseband_rec.take();
        self.baseband_export = previous.baseband_export.take();
        self.baseband_pos = previous.baseband_pos;
        self.gap_audio = previous.gap_audio;
        self.gap_baseband = previous.gap_baseband;
        self.doppler = previous.doppler;
        self.ramp_left = previous.ramp_left;
        self.place();
    }

    /// Takes over what outlives a decoder change: the publication order, the input position,
    /// the transmit feed unless this host was built with a feed of its own, and what the change
    /// cuts short in the decoder it replaces, which goes out with this host's first block.
    pub(super) fn follow(&mut self, previous: &mut Self) {
        self.publisher.queue.follow(&previous.publisher.queue);
        self.next_input = previous.next_input;
        if self.transmit_feed.is_none() {
            self.transmit_feed = previous.transmit_feed.take();
        }
        previous.cut_short();
        previous.outputs.leave_to(&mut self.outputs);
    }

    /// Writes `tap` from its first block on, for a host built to take over a channel whose
    /// transmitter waits on it.
    pub(crate) fn feed_transmitter(&mut self, tap: crate::transmit::TxFeedTap) {
        self.transmit_feed = Some(tap);
    }

    pub(super) fn process_at(&mut self, input: &[Complex<f32>], index: u64, center_hz: f64) {
        self.process_shared_at(input, index, center_hz, None);
    }

    pub(super) fn subband(&mut self, center_hz: f64, sample_rate: f64) -> Option<usize> {
        self.follow_center(center_hz);
        (self.in_band && self.device_rate == sample_rate)
            .then(|| self.ddc.band())
            .flatten()
    }

    pub(super) fn process_shared_at(
        &mut self,
        input: &[Complex<f32>],
        index: u64,
        center_hz: f64,
        selected: Option<&[Complex<f32>]>,
    ) {
        if let Some(next) = self.next_input
            && next != index
        {
            let lost = self.skip_input(index.saturating_sub(next));
            self.reset_chain();
            if index < next || !self.bridge(lost) {
                self.cut_short();
                self.renewing = true;
            }
        }
        self.next_input = Some(index.saturating_add(input.len() as u64));
        if selected.is_some() {
            self.process_selected_block(input, center_hz, selected);
        } else {
            self.process(input, center_hz);
        }
    }

    /// Books `count` device samples that never came and says how many decoder input samples
    /// they were.
    fn skip_input(&mut self, count: u64) -> u64 {
        self.gap_baseband += count as f64 * self.input_rate / self.device_rate;
        let baseband = self.gap_baseband as u64;
        self.gap_baseband -= baseband as f64;
        self.baseband_pos = self.baseband_pos.saturating_add(baseband);
        self.gap_audio += count as f64 * f64::from(AUDIO_RATE) / self.device_rate;
        let audio = self.gap_audio as u64;
        self.gap_audio -= audio as f64;
        self.sinks.pcm_pos.fetch_add(audio, Ordering::Relaxed);
        if self.produces_video {
            self.sinks.video_pos.fetch_add(baseband, Ordering::Relaxed);
        }
        baseband
    }

    /// Asks the decoder to pick up after `lost` input samples itself. False when it cannot or
    /// is about to be replaced anyway.
    fn bridge(&mut self, lost: u64) -> bool {
        if self.renewing || self.untouched {
            return false;
        }
        let mark = self.outputs.mark();
        let bridged = catch_unwind(AssertUnwindSafe(|| {
            self.rx.skipped(lost, &mut self.outputs)
        }));
        bridged.unwrap_or_else(|_| {
            self.lose(&mark);
            false
        })
    }

    /// When the first sample of the next input was captured, if the source's clock is known.
    pub(super) fn captured_at(&mut self, time: Option<std::time::SystemTime>) {
        self.captured = time;
    }

    pub(super) fn process(&mut self, input: &[Complex<f32>], center_hz: f64) {
        for block in input.chunks(dsp_block_len(self.device_rate)) {
            self.process_block(block, center_hz);
            let spent =
                std::time::Duration::try_from_secs_f64(block.len() as f64 / self.device_rate);
            self.captured = self
                .captured
                .zip(spent.ok())
                .and_then(|(time, spent)| time.checked_add(spent));
        }
    }

    #[cfg(test)]
    fn process_and_flush(&mut self, input: &[Complex<f32>], center_hz: f64) {
        for block in input.chunks(dsp_block_len(self.device_rate)) {
            self.process(block, center_hz);
            self.publisher.queue.flush();
        }
    }

    fn process_block(&mut self, input: &[Complex<f32>], center_hz: f64) {
        self.process_selected_block(input, center_hz, None);
    }

    fn process_selected_block(
        &mut self,
        input: &[Complex<f32>],
        center_hz: f64,
        selected: Option<&[Complex<f32>]>,
    ) {
        self.ramp_doppler(input.len());
        self.sinks
            .shift_hz
            .store(self.doppler.shift_hz.to_bits(), Ordering::Relaxed);
        self.follow_center(center_hz);
        if !self.in_band {
            self.sinks
                .level_db
                .store(sdrmm_dsp::LEVEL_FLOOR_DB.to_bits(), Ordering::Relaxed);
            self.sinks
                .peak_db
                .store(sdrmm_dsp::LEVEL_FLOOR_DB.to_bits(), Ordering::Relaxed);
            self.sinks
                .squelch_db
                .store(f32::NAN.to_bits(), Ordering::Relaxed);
            self.skip_input(input.len() as u64);
            return;
        }
        let ready = !self.renewing || self.renew();
        if !ready {
            self.outputs.skip(1);
        }
        self.follow_lo_artifact();
        if self.ddc.select_shared(selected.is_some()) {
            self.filter.reset();
            self.reset_front_end();
            self.squelch.reset();
        }
        self.ddc.process(input, selected, &mut self.scratch);
        if self.scratch.is_empty() {
            return;
        }
        if let Some(blanker) = &mut self.blanker {
            blanker.process(&mut self.scratch);
        }
        let shaped = match &mut self.if_stage {
            Some(stage) => stage.process(&self.scratch),
            None => &self.scratch,
        };
        self.filter.process(shaped, &mut self.filtered);
        self.meter.process(&self.filtered);
        self.sinks
            .level_db
            .store(self.meter.level_db().to_bits(), Ordering::Relaxed);
        self.sinks
            .peak_db
            .store(self.meter.peak_db().to_bits(), Ordering::Relaxed);
        let baseband_start = self.baseband_pos;
        self.sink_baseband();
        let open = !self.squelched || self.squelch.process(&self.filtered, &self.scratch);
        if self.has_audio && open {
            self.sinks.audio_open.store(true, Ordering::Relaxed);
        }
        self.sinks.squelch_db.store(
            if self.squelched {
                self.squelch.threshold_db().to_bits()
            } else {
                f32::NAN.to_bits()
            },
            Ordering::Relaxed,
        );
        let video_pos = if self.produces_video {
            self.sinks
                .video_pos
                .fetch_add(self.filtered.len() as u64, Ordering::Relaxed)
                + self.filtered.len() as u64
        } else {
            0
        };
        let wanted = self.publisher.wanted();
        self.outputs
            .symbols
            .set_wanted(wanted & SYMBOLS_WANTED != 0);
        self.outputs.set_video_wanted(wanted & VIDEO_WANTED != 0);
        let mut silence = 0;
        if let Some(time) = self.captured {
            self.rx.captured_at(time);
        }
        let heard = ready && open && self.decode(false);
        if !heard {
            if ready && !open && self.emits_events {
                self.gated.clear();
                self.gated
                    .resize(self.filtered.len(), Complex::new(0.0, 0.0));
                self.decode(true);
            }
            self.zero_carry += self.filtered.len() as f64 * self.pcm_per_input;
            self.outputs.audio_pcm.clear();
            silence = self.zero_carry as usize;
            self.zero_carry -= silence as f64;
        }
        self.publish(
            wanted,
            self.filtered.len(),
            baseband_start,
            silence,
            video_pos,
        );
    }

    /// Hands the outputs of a block to the publisher with the first `carried` filtered samples
    /// it was decoded from, which started at `baseband_start`.
    fn publish(
        &mut self,
        wanted: u8,
        carried: usize,
        baseband_start: u64,
        silence: usize,
        video_pos: u64,
    ) {
        self.publish_losses();
        let frames = if self.outputs.audio_pcm.is_empty() {
            silence
        } else {
            self.outputs.audio_pcm.len() / usize::from(self.audio_channels)
        };
        let audio_start = self
            .sinks
            .pcm_pos
            .fetch_add(frames as u64, Ordering::Relaxed);
        let published = self.publisher.queue.submit(|packet| {
            self.outputs.hand_over(&mut packet.outputs);
            packet.iq_wanted = wanted & IQ_WANTED != 0;
            packet.symbols_wanted = wanted & SYMBOLS_WANTED != 0;
            packet.iq_start = baseband_start;
            packet.input_len = carried;
            if packet.iq_wanted || self.baseband_rec.is_some() {
                packet.iq.extend_from_slice(&self.filtered[..carried]);
            }
            packet.audio_start = audio_start;
            packet.silence = silence;
            packet.channels = self.audio_channels;
            packet.frequency = self.frequency_hz;
            packet.video_position = video_pos;
            packet.recorder.clone_from(&self.audio_rec);
            packet.baseband_recorder.clone_from(&self.baseband_rec);
        });
        self.outputs.reset();
        if !published {
            if let Some(tap) = self.baseband_rec.take() {
                tap.publication_failed();
            }
            if let Some(taps) = &self.audio_rec {
                taps.publication_failed();
            }
        }
    }

    /// The source ended, as a recording does when it has played out. The decoder hands out
    /// what it held back for input to come, and that goes out now, since no block follows to
    /// carry it. Input that comes later, as when the recording starts over, starts afresh.
    pub(super) fn ended(&mut self) {
        self.restart_chain();
        let video_pos = if self.produces_video {
            self.sinks.video_pos.load(Ordering::Relaxed)
        } else {
            0
        };
        self.publish(self.publisher.wanted(), 0, self.baseband_pos, 0, video_pos);
    }

    /// Has the publisher send what it has not heard of, once no block is left to follow it.
    pub(super) fn wake_publisher(&mut self) {
        self.publisher.queue.wake();
    }

    /// Swaps the decoder for the spare built at the channel's frequency. False while no such
    /// spare is ready; the block then goes out as silence, booked as skipped.
    fn renew(&mut self) -> bool {
        if !self.publisher.take_over(&mut self.rx) {
            return false;
        }
        self.took_over();
        true
    }

    /// Tells a decoder that just took over what the one before it had been told.
    fn took_over(&mut self) {
        self.rx.position_changed(self.position.as_ref());
        self.lo_artifact_hz = None;
        self.renewing = false;
        self.untouched = true;
    }

    /// Runs the decoder on the filtered block, or on the gated one, and says whether it ran clean.
    /// A decoder that panics loses the block, counts it as skipped and is swapped for a fresh one
    /// on the next block, so one bad frame never stops the other channels on the radio.
    fn decode(&mut self, gated: bool) -> bool {
        let input = if gated { &self.gated } else { &self.filtered };
        self.untouched = false;
        let mark = self.outputs.mark();
        let ran = catch_unwind(AssertUnwindSafe(|| {
            self.rx.process(input, &mut self.outputs);
        }));
        if ran.is_ok() {
            return true;
        }
        self.lose(&mark);
        self.outputs.skip(1);
        false
    }

    /// Has the decoder hand out what ends here: a picture or a line read so far. One already
    /// told, or broken, and so waiting on a fresh one, is left alone.
    fn cut_short(&mut self) {
        if self.renewing {
            return;
        }
        let mark = self.outputs.mark();
        let cut = catch_unwind(AssertUnwindSafe(|| {
            self.rx.retuned(&mut self.outputs);
        }));
        if cut.is_err() {
            self.lose(&mark);
        }
    }

    /// The decoder panicked: what it wrote since `mark` goes, what was handed out before stays,
    /// and a fresh decoder takes over on the next block.
    fn lose(&mut self, mark: &Mark) {
        self.outputs.rewind(mark);
        self.renewing = true;
        self.crashed = self.crashed.saturating_add(1);
        if self.crashed == 1 {
            tracing::error!(
                frequency_hz = self.frequency_hz,
                "a decoder panicked; it restarts and its lost blocks count as skipped"
            );
        }
    }

    /// Adds what this block lost to the channel's counts, which therefore only grow, whatever
    /// replaced the decoder in between.
    fn publish_losses(&mut self) {
        let lost = self.outputs.losses();
        add_count(&self.sinks.rejected, lost.rejected());
        add_count(&self.sinks.skipped, lost.skipped());
    }

    fn sink_baseband(&mut self) {
        self.baseband_pos += self.filtered.len() as u64;
        if self
            .transmit_feed
            .as_mut()
            .is_some_and(|feed| !feed.push(&self.filtered, self.input_rate))
        {
            self.transmit_feed = None;
        }
        if self.baseband_rec.is_none() && self.baseband_export.is_none() {
            return;
        }
        if self.baseband_rec.as_ref().is_some_and(|tap| !tap.healthy()) {
            self.baseband_rec = None;
        }
        if self
            .baseband_export
            .as_mut()
            .is_some_and(|tap| !tap.push(&self.filtered))
        {
            self.baseband_export = None;
        }
    }

    /// Keeps the decoder on its own frequency while the radio moves under it, and mutes it for as
    /// long as the radio is tuned somewhere it cannot hear.
    fn follow_center(&mut self, center_hz: f64) {
        if center_hz == self.center_hz {
            return;
        }
        self.center_hz = center_hz;
        self.place();
    }

    /// The decoder a retune to `settings` hands the DSP thread, built here off it for a radio
    /// at `device_rate`; none for a decoder that keeps its state over a retune.
    pub(crate) fn retuned_decoder(
        settings: &ChannelSettings,
        device_rate: f64,
    ) -> Result<Option<Box<dyn Channel>>, ChannelError> {
        if sdrmm_decoder::retune_of(settings.params.type_id()) != Retune::Fresh {
            return Ok(None);
        }
        let input_rate = sdrmm_decoder::input_rate(&settings.params);
        sdrmm_decoder::create(decoder_ctx(input_rate, device_rate), settings).map(Some)
    }

    /// Moves the channel to another frequency without rebuilding the host, as a scan stepping
    /// through its targets does. `fresh`, built for the new frequency by
    /// [`Self::retuned_decoder`], takes over at once; without it the spare does on the next
    /// block. Hands back the decoder to retire off the DSP thread.
    pub(crate) fn retune(
        &mut self,
        frequency_hz: f64,
        fresh: Option<Box<dyn Channel>>,
    ) -> Option<Box<dyn Channel>> {
        if frequency_hz == self.frequency_hz {
            return fresh;
        }
        self.frequency_hz = frequency_hz;
        self.publisher.tune(frequency_hz);
        let old = fresh.map(|fresh| self.hand_over(fresh));
        self.place();
        old
    }

    /// Has `fresh` take over from the decoder, which hands out what the move cuts short and
    /// comes back to be retired.
    fn hand_over(&mut self, mut fresh: Box<dyn Channel>) -> Box<dyn Channel> {
        self.cut_short();
        std::mem::swap(&mut self.rx, &mut fresh);
        self.took_over();
        fresh
    }

    fn place(&mut self) {
        if self.aim() {
            self.restart_chain();
        }
    }

    pub(crate) fn steer(&mut self, doppler: Doppler) {
        self.doppler = doppler;
        self.ramp_left = (DOPPLER_RAMP_S * self.device_rate) as u64;
        self.glide();
    }

    fn ramp_doppler(&mut self, samples: usize) {
        if self.ramp_left == 0 || self.doppler.rate_hz_s == 0.0 {
            return;
        }
        let ramped = (samples as u64).min(self.ramp_left);
        self.ramp_left -= ramped;
        self.doppler.shift_hz += self.doppler.rate_hz_s * ramped as f64 / self.device_rate;
        self.glide();
    }

    fn glide(&mut self) {
        let was_in_band = self.in_band;
        if self.aim() && !was_in_band {
            self.restart_chain();
        }
    }

    /// Points the channel at its frequency and says whether it moved. Coming back on the window
    /// is a move even to the offset it left: what was heard before the absence ended there.
    fn aim(&mut self) -> bool {
        let was_in_band = self.in_band;
        let tuned_hz = self.frequency_hz + self.doppler.shift_hz;
        if let Some(stage) = &mut self.if_stage {
            stage.retune(tuned_hz);
        }
        let offset_hz = tuned_hz - self.center_hz;
        self.in_band = reaches(
            offset_hz,
            self.band_low_hz,
            self.band_high_hz,
            self.device_rate,
        );
        if !self.in_band || (was_in_band && offset_hz == self.offset_hz) {
            return false;
        }
        self.offset_hz = offset_hz;
        self.ddc.set_offset(offset_hz);
        true
    }

    /// Tells the decoder it moved, then has a fresh one take over unless it keeps its state. What
    /// the move cuts short goes out with the next block, since `outputs` is only emptied once a
    /// block is published.
    fn restart_chain(&mut self) {
        self.cut_short();
        if self.retune == Retune::Fresh && !self.untouched {
            self.renewing = true;
        }
        self.reset_chain();
    }

    fn reset_chain(&mut self) {
        self.ddc.reset();
        self.filter.reset();
        self.reset_front_end();
        self.squelch.reset();
        self.lo_artifact_hz = None;
    }

    fn reset_front_end(&mut self) {
        if let Some(blanker) = &mut self.blanker {
            blanker.reset();
        }
        if let Some(stage) = &mut self.if_stage {
            stage.reset();
        }
    }

    fn follow_lo_artifact(&mut self) {
        let at = -self.offset_hz;
        let inside = at.abs() < self.input_rate / 2.0;
        let artifact = inside.then_some(at);
        if artifact != self.lo_artifact_hz {
            self.lo_artifact_hz = artifact;
            self.rx.lo_artifact_at(artifact);
        }
    }

    pub(crate) fn position_changed(&mut self, fix: Option<&PositionFix>) {
        self.position = fix.cloned();
        self.rx.position_changed(fix);
    }

    /// Takes a fix on the DSP thread without copying it and hands back the one it replaces, so
    /// the caller frees that off the hot path.
    pub(super) fn swap_position(&mut self, fix: Option<PositionFix>) -> Option<PositionFix> {
        self.rx.position_changed(fix.as_ref());
        std::mem::replace(&mut self.position, fix)
    }

    pub(super) fn set_audio_recordings(&mut self, taps: Option<AudioTaps>) -> Option<AudioTaps> {
        std::mem::replace(&mut self.audio_rec, taps)
    }

    /// Swaps the baseband recording tap and hands back the one it replaces.
    pub(super) fn set_baseband_recording(
        &mut self,
        tap: Option<RecorderTap>,
    ) -> Option<RecorderTap> {
        std::mem::replace(&mut self.baseband_rec, tap)
    }

    /// Swaps the baseband export tap and hands back the one it replaces.
    pub(super) fn set_baseband_export(
        &mut self,
        tap: Option<NetworkExportTap>,
    ) -> Option<NetworkExportTap> {
        std::mem::replace(&mut self.baseband_export, tap)
    }

    /// Swaps the tap that feeds a transmitter and hands back the one it replaces.
    pub(super) fn set_transmit_feed(
        &mut self,
        tap: Option<crate::transmit::TxFeedTap>,
    ) -> Option<crate::transmit::TxFeedTap> {
        std::mem::replace(&mut self.transmit_feed, tap)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::f64::consts::TAU;

    use sdrmm_wire::{ChannelParams, IfFilter, IfNotch, NoiseBlankerSettings, Sideband};

    use sdrmm_channels::AmParams;

    use sdrmm_channels::NfmParams;

    use sdrmm_channels::SsbParams;

    use sdrmm_channels::WfmParams;

    use super::{super::DSP_BLOCK, *};
    use crate::audio::PcmPayload;

    const RATE: f64 = 48_000.0;
    const BLOCK: usize = 480;
    const CENTER: f64 = 100_000_000.0;

    fn nfm_settings(squelch: sdrmm_wire::Squelch) -> ChannelSettings {
        ChannelSettings {
            frequency_hz: CENTER,
            squelch,
            params: ChannelParams::new("nfm", &NfmParams::default()).expect("nfm settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        }
    }

    pub(crate) fn sinks(
        pcm_tx: broadcast::Sender<PcmBlock>,
        pcm_pos: Arc<AtomicU64>,
    ) -> ChannelSinks {
        ChannelSinks {
            publication: Arc::new(crate::metrics::QueueMetrics::default()),
            pcm_tx,
            pcm_pos,
            video_tx: broadcast::channel(8).0,
            video_pos: Arc::new(AtomicU64::new(0)),
            iq_tx: broadcast::channel(crate::iq::IQ_CHANNEL_CAP).0,
            symbol_tx: broadcast::channel(crate::symbols::SYMBOL_CHANNEL_CAP).0,
            level_db: Arc::new(AtomicU32::new(sdrmm_dsp::LEVEL_FLOOR_DB.to_bits())),
            peak_db: Arc::new(AtomicU32::new(sdrmm_dsp::LEVEL_FLOOR_DB.to_bits())),
            squelch_db: Arc::new(AtomicU32::new(f32::NAN.to_bits())),
            audio_open: Arc::new(AtomicBool::new(false)),
            hushed: Arc::new(AtomicBool::new(false)),
            shift_hz: Arc::new(AtomicU64::new(0.0_f64.to_bits())),
            rejected: Arc::new(AtomicU32::new(0)),
            skipped: Arc::new(AtomicU32::new(0)),
        }
    }

    fn host(settings: &ChannelSettings) -> (Box<ChannelHost>, broadcast::Receiver<PcmBlock>) {
        let (pcm_tx, pcm_rx) = broadcast::channel(4096);
        let host = ChannelHost::build(
            RATE,
            CENTER,
            settings,
            sinks(pcm_tx, Arc::new(AtomicU64::new(0))),
            DecodedSink::null(),
        )
        .expect("host builds");
        (host, pcm_rx)
    }

    fn tapped_host(
        settings: &ChannelSettings,
    ) -> (Box<ChannelHost>, broadcast::Receiver<crate::iq::IqBlock>) {
        let (pcm_tx, _pcm_rx) = broadcast::channel(4096);
        let mut built = sinks(pcm_tx, Arc::new(AtomicU64::new(0)));
        let (iq_tx, iq_rx) = broadcast::channel(64);
        built.iq_tx = iq_tx;
        let host = ChannelHost::build(RATE, CENTER, settings, built, DecodedSink::null())
            .expect("host builds");
        (host, iq_rx)
    }

    pub(crate) fn nfm_host() -> (Box<ChannelHost>, broadcast::Receiver<PcmBlock>) {
        host(&nfm_settings(sdrmm_wire::Squelch::Off))
    }

    fn tone(freq_hz: f64, amp: f32, len: usize) -> Vec<Complex<f32>> {
        (0..len)
            .map(|k| {
                let p = TAU * freq_hz * k as f64 / RATE;
                Complex::new(p.cos() as f32 * amp, p.sin() as f32 * amp)
            })
            .collect()
    }

    fn run(
        host: &mut ChannelHost,
        rx: &mut broadcast::Receiver<PcmBlock>,
        input: &[Complex<f32>],
    ) -> Vec<PcmBlock> {
        let mut blocks = Vec::new();
        for chunk in input.chunks(BLOCK) {
            host.process_and_flush(chunk, CENTER);
            while let Ok(block) = rx.try_recv() {
                blocks.push(block);
            }
        }
        blocks
    }

    fn goertzel_power(samples: &[f32], freq_hz: f64) -> f64 {
        let w = TAU * freq_hz / RATE;
        let coeff = 2.0 * w.cos();
        let (mut s1, mut s2) = (0.0f64, 0.0f64);
        for &x in samples {
            let s0 = f64::from(x) + coeff * s1 - s2;
            s2 = s1;
            s1 = s0;
        }
        coeff.mul_add(-(s1 * s2), s1 * s1 + s2 * s2)
    }

    fn assert_silence_after_settle(blocks: &[PcmBlock], settle: u64, what: &str) {
        assert!(
            !blocks.is_empty(),
            "closed gate must still emit keep-alive fill"
        );
        let settled = blocks.iter().filter(|b| b.start_frame >= settle);
        let mut seen = 0usize;
        for block in settled {
            seen += 1;
            assert!(
                matches!(block.payload, PcmPayload::Silence(_)),
                "{what}: gate open on out-of-channel energy at stamp {}",
                block.start_frame
            );
        }
        assert!(seen > 0, "no settled blocks to judge");
    }

    #[test]
    fn the_block_buffers_are_reserved_before_the_first_sample_arrives() {
        let (mut host, _rx) = host(&nfm_settings(sdrmm_wire::Squelch::Off));
        let room = iq_capacity(host.input_rate, host.device_rate);
        let reserved = |host: &ChannelHost| {
            (
                host.scratch.capacity(),
                host.filtered.capacity(),
                host.gated.capacity(),
            )
        };
        assert!(reserved(&host).0 >= room);
        assert!(reserved(&host).1 >= room);
        assert!(reserved(&host).2 >= room);
        let before = reserved(&host);
        host.process_and_flush(&tone(1200.0, 0.5, BLOCK), CENTER);
        let full = tone(1200.0, 0.5, dsp_block_len(RATE));
        host.process_at(&full, BLOCK as u64, CENTER);
        assert_eq!(reserved(&host), before, "a full block regrew a dsp buffer");
    }

    #[test]
    fn a_settled_channel_block_allocates_nothing_on_the_dsp_thread() {
        let (mut host, _rx) = host(&nfm_settings(sdrmm_wire::Squelch::Off));
        let block = tone(1200.0, 0.5, dsp_block_len(RATE));
        host.process_and_flush(&block, CENTER);
        sdrmm_test_support::assert_no_alloc("channel block on the dsp thread", || {
            host.process_at(&block, dsp_block_len(RATE) as u64, CENTER);
        });
        host.publisher.queue.flush();
    }

    fn shaped_nfm_settings(notch_hz: f64) -> ChannelSettings {
        ChannelSettings {
            if_filter: IfFilter {
                enabled: true,
                high_hz: Some(4_000.0),
                notches: vec![IfNotch {
                    frequency_hz: notch_hz,
                    width_hz: 200.0,
                }],
                ..IfFilter::default()
            },
            ..nfm_settings(sdrmm_wire::Squelch::Off)
        }
    }

    fn carrier_level(host: &mut ChannelHost, carrier_hz: f64, center_hz: f64) -> f32 {
        let carrier = tone(carrier_hz - center_hz, 0.5, BLOCK * 40);
        for block in carrier.chunks(BLOCK) {
            host.process_and_flush(block, center_hz);
        }
        let power: f32 = host
            .filtered
            .iter()
            .map(num_complex::Complex::norm_sqr)
            .sum();
        (power / host.filtered.len() as f32).sqrt()
    }

    #[test]
    fn a_shaped_channel_block_allocates_nothing_on_the_dsp_thread() {
        let (mut host, _rx) = host(&shaped_nfm_settings(CENTER + 2_000.0));
        let block = tone(1200.0, 0.5, dsp_block_len(RATE));
        host.process_and_flush(&block, CENTER);
        sdrmm_test_support::assert_no_alloc("shaped channel block on the dsp thread", || {
            host.process_at(&block, dsp_block_len(RATE) as u64, CENTER);
        });
        host.publisher.queue.flush();
    }

    #[test]
    fn an_if_notch_holds_its_radio_frequency_while_radio_and_channel_move() {
        let carrier_hz = CENTER + 2_000.0;
        let (mut open, _rx) = host(&nfm_settings(sdrmm_wire::Squelch::Off));
        assert!(carrier_level(&mut open, carrier_hz, CENTER) > 0.3);
        let (mut host, _rx) = host(&shaped_nfm_settings(carrier_hz));
        assert!(carrier_level(&mut host, carrier_hz, CENTER) < 0.01);
        assert!(carrier_level(&mut host, carrier_hz, CENTER + 5_000.0) < 0.01);
        host.retune(CENTER + 1_000.0, None);
        assert!(carrier_level(&mut host, carrier_hz, CENTER + 5_000.0) < 0.01);
    }

    #[test]
    fn if_edges_cut_a_neighbour_the_decoder_filter_would_pass() {
        let neighbour_hz = CENTER + 5_000.0;
        let (mut open, _rx) = host(&nfm_settings(sdrmm_wire::Squelch::Off));
        assert!(carrier_level(&mut open, neighbour_hz, CENTER) > 0.3);
        let (mut shaped, _rx) = host(&shaped_nfm_settings(CENTER + 2_000.0));
        assert!(carrier_level(&mut shaped, neighbour_hz, CENTER) < 0.01);
    }

    #[test]
    fn a_retune_moves_the_decoder_and_a_step_off_the_window_mutes_it() {
        let (mut host, _rx) = host(&nfm_settings(sdrmm_wire::Squelch::Off));
        assert!(host.in_band);
        host.retune(CENTER + 10_000.0, None);
        assert_eq!(host.offset_hz, 10_000.0);
        assert!(
            host.in_band,
            "10 kHz off centre sits inside a 48 kHz window"
        );

        host.retune(CENTER + 40_000.0, None);
        assert!(!host.in_band, "40 kHz off centre falls outside the window");
        assert_eq!(
            host.offset_hz, 10_000.0,
            "an unreachable offset is not mixed to"
        );

        host.process_and_flush(&tone(1200.0, 0.5, BLOCK), CENTER + 40_000.0);
        assert!(
            host.in_band,
            "the radio moving over the decoder brings it back"
        );
        assert_eq!(host.offset_hz, 0.0);
    }

    #[test]
    fn a_gap_resets_the_receiver_and_advances_pcm_and_iq_timestamps() {
        let (mut used, mut received) = host(&nfm_settings(sdrmm_wire::Squelch::Off));
        let first = tone(1200.0, 0.5, BLOCK);
        used.process_at(&first, 0, 100e6);
        used.publisher.queue.flush();
        let before = received.try_recv().expect("first PCM");
        let before_len = match before.payload {
            PcmPayload::Samples(ref samples) => samples.len(),
            PcmPayload::Silence(n) => n,
        };
        let signal = tone(3400.0, 0.25, BLOCK);
        used.process_at(&signal, BLOCK as u64 + 4800, 100e6);
        used.publisher.queue.flush();
        let after = received.try_recv().expect("post-gap PCM");
        assert_eq!(
            after.start_frame,
            before.start_frame + before_len as u64 + 4800
        );
        assert_eq!(used.baseband_pos, (BLOCK * 2 + 4800) as u64);
        let (mut fresh, mut fresh_pcm) = host(&nfm_settings(sdrmm_wire::Squelch::Off));
        fresh.process_at(&signal, 0, 100e6);
        fresh.publisher.queue.flush();
        let reference = fresh_pcm.try_recv().expect("fresh PCM");
        match (after.payload, reference.payload) {
            (PcmPayload::Samples(after), PcmPayload::Samples(reference)) => {
                assert_eq!(after, reference);
            }
            _ => panic!("expected decoded PCM"),
        }
    }

    #[test]
    fn a_decoder_that_bridges_a_gap_keeps_running() {
        struct Bridge(Arc<AtomicU64>);
        impl Channel for Bridge {
            fn apply(
                &mut self,
                _settings: ChannelSettings,
                _out: &mut ChannelOutputs,
            ) -> Result<(), ChannelError> {
                Ok(())
            }

            fn skipped(&mut self, samples: u64, _out: &mut ChannelOutputs) -> bool {
                self.0.fetch_add(samples, Ordering::Relaxed);
                true
            }

            fn process(&mut self, _iq: &[Complex<f32>], _out: &mut ChannelOutputs) {}
        }
        let (mut host, _rx) = host(&nfm_settings(sdrmm_wire::Squelch::Off));
        let lost = Arc::new(AtomicU64::new(0));
        host.rx = Box::new(Bridge(lost.clone()));
        let block = tone(1200.0, 0.5, BLOCK);
        host.process_at(&block, 0, CENTER);
        host.process_at(&block, BLOCK as u64 + 4800, CENTER);
        assert!(!host.renewing, "the decoder carries on");
        let expected = 4800.0 * host.input_rate / host.device_rate;
        assert!((lost.load(Ordering::Relaxed) as f64 - expected).abs() <= 1.0);
    }

    #[test]
    fn shared_bands_keep_pcm_continuous_across_membership_and_tuning_changes() {
        for rate in [2_048_000.0, 2_400_000.0, 20_000_000.0] {
            keep_shared_pcm_continuous(rate);
        }
    }

    fn keep_shared_pcm_continuous(rate: f64) {
        use super::super::subbands::Subbands;

        let near = 0.005 * rate;
        let mut settings = nfm_settings(sdrmm_wire::Squelch::Off);
        settings.frequency_hz = CENTER + near;
        let (pcm_tx, mut pcm_rx) = broadcast::channel(4096);
        let mut channels = vec![(
            1,
            ChannelHost::build(
                rate,
                CENTER,
                &settings,
                sinks(pcm_tx, Arc::new(AtomicU64::new(0))),
                DecodedSink::null(),
            )
            .unwrap(),
        )];
        let mut bank = Subbands::new(rate);
        let input = vec![Complex::new(0.5, 0.25); dsp_block_len(rate)];
        let mut index = 0;
        let mut expected = 0;
        for (stage, count) in [1, 2, 7, 8, 7, 8, 13, 2, 1].into_iter().enumerate() {
            channels.truncate(count);
            while channels.len() < count {
                let id = channels.len() as u32 + 1;
                let (pcm_tx, _) = broadcast::channel(8);
                channels.push((
                    id,
                    ChannelHost::build(
                        rate,
                        CENTER,
                        &settings,
                        sinks(pcm_tx, Arc::new(AtomicU64::new(0))),
                        DecodedSink::null(),
                    )
                    .unwrap(),
                ));
            }
            let center = CENTER + stage as f64 * 1000.0;
            let offset = if stage >= 2 { 0.085 * rate } else { near };
            let plan = sdrmm_dsp::tuning::subband::SubbandPlan::new(rate).unwrap();
            let target = plan.select(offset, 48_000.0).unwrap();
            for (index, (_, host)) in channels.iter_mut().enumerate() {
                let offset = if count >= 7 && index > 0 {
                    let band = index - 1 + usize::from(index > target);
                    plan.center(band) + near
                } else {
                    offset
                };
                let mut tuned = settings.clone();
                tuned.frequency_hz = center + offset;
                let fresh = ChannelHost::retuned_decoder(&tuned, rate).expect("a retuned decoder");
                host.retune(tuned.frequency_hz, fresh);
            }
            for _ in 0..100 {
                bank.prepare(&mut channels, center, rate);
                bank.process(&input, index);
                for (_, host) in &mut channels {
                    let selected = host
                        .subband(center, rate)
                        .and_then(|band| bank.samples(band));
                    assert_eq!(selected.is_some(), count == 2 || bank.uses_bank());
                    host.process_shared_at(&input, index, center, selected);
                    host.publisher.queue.flush();
                }
                index += input.len() as u64;
                while let Ok(block) = pcm_rx.try_recv() {
                    assert_eq!(block.start_frame, expected);
                    let PcmPayload::Samples(samples) = block.payload else {
                        panic!("PCM");
                    };
                    assert!(samples.iter().all(|sample| sample.is_finite()));
                    expected += samples.len() as u64;
                }
            }
        }
        let nominal = index as f64 * 48_000.0 / rate;
        assert!(
            (expected as f64 - nominal).abs() < 16.0,
            "frames={expected} nominal={nominal}"
        );
        index += (rate / 100.0) as u64;
        let center = CENTER + 3000.0;
        bank.process(&input, index);
        let host = &mut channels[0].1;
        let selected = host
            .subband(center, rate)
            .and_then(|band| bank.samples(band));
        host.process_shared_at(&input, index, center, selected);
        host.publisher.queue.flush();
        assert_eq!(pcm_rx.try_recv().unwrap().start_frame, expected + 480);
    }

    #[test]
    fn adjacent_tone_does_not_open_the_squelch() {
        let (mut host, mut rx) = host(&nfm_settings(sdrmm_wire::Squelch::Manual {
            level_db: -30.0,
        }));
        let blocks = run(&mut host, &mut rx, &tone(15_000.0, 0.35, 48_000));
        assert_silence_after_settle(&blocks, 24_000, "nfm");
    }

    #[test]
    fn ssb_squelch_gates_on_the_sideband_not_the_ddc_passband() {
        let settings = ChannelSettings {
            frequency_hz: CENTER,
            squelch: sdrmm_wire::Squelch::Manual { level_db: -50.0 },
            params: ChannelParams::new(
                "ssb",
                &SsbParams {
                    sideband: Sideband::Usb,
                    bandwidth_hz: 2_700.0,
                },
            )
            .expect("ssb settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        };
        let (mut host, mut rx) = host(&settings);
        let blocks = run(&mut host, &mut rx, &tone(10_000.0, 1.0, 48_000));
        assert_silence_after_settle(&blocks, 24_000, "ssb");
    }

    fn noise(len: usize) -> Vec<Complex<f32>> {
        sdrmm_decoder_test_support::complex_noise(0x1234_5679, 0.001, len)
    }

    fn am_settings(squelch: sdrmm_wire::Squelch) -> ChannelSettings {
        ChannelSettings {
            frequency_hz: CENTER,
            squelch,
            params: ChannelParams::new("am", &AmParams::default()).expect("am settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        }
    }

    #[test]
    fn an_am_gate_set_just_above_the_floor_closes_again_after_a_burst() {
        let (mut probe, mut probe_rx) = host(&am_settings(sdrmm_wire::Squelch::Off));
        let _ = run(&mut probe, &mut probe_rx, &noise(96_000));
        let floor = f32::from_bits(probe.sinks.level_db.load(Ordering::Relaxed));

        let (mut host, mut rx) = host(&am_settings(sdrmm_wire::Squelch::Manual {
            level_db: floor + 3.0,
        }));
        let quiet = run(&mut host, &mut rx, &noise(48_000));
        assert_silence_after_settle(&quiet, 24_000, "am floor");

        let loud = run(&mut host, &mut rx, &tone(0.0, 0.5, 48_000));
        assert!(
            loud.iter()
                .any(|b| matches!(b.payload, PcmPayload::Samples(_))),
            "the carrier never opened the gate"
        );

        let settle = host.sinks.pcm_pos.load(Ordering::Relaxed) + 24_000;
        let after = run(&mut host, &mut rx, &noise(96_000));
        assert_silence_after_settle(&after, settle, "am floor after a burst");
    }

    #[test]
    fn an_automatic_squelch_finds_its_own_threshold() {
        let settings = nfm_settings(sdrmm_wire::Squelch::Auto { margin_db: 8.0 });
        let (mut host, mut rx) = host(&settings);
        let published = host.sinks.squelch_db.clone();

        let quiet = run(&mut host, &mut rx, &noise(96_000));
        assert_silence_after_settle(&quiet, 24_000, "auto squelch on noise");
        let threshold = f32::from_bits(published.load(Ordering::Relaxed));
        assert!(
            (-100.0..-30.0).contains(&threshold),
            "threshold landed at {threshold} dB, nowhere near the noise it heard"
        );

        let loud = run(&mut host, &mut rx, &tone(0.0, 0.5, 48_000));
        assert!(
            loud.iter()
                .any(|b| matches!(b.payload, PcmPayload::Samples(_))),
            "the carrier never opened the gate"
        );
    }

    #[test]
    fn an_automatic_wfm_squelch_closes_after_the_noise_steps_up() {
        const DEVICE_RATE: f64 = 960_000.0;
        let settings = ChannelSettings {
            frequency_hz: CENTER,
            squelch: sdrmm_wire::Squelch::Auto { margin_db: 8.0 },
            params: ChannelParams::new("wfm", &WfmParams::default()).expect("wfm settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        };
        let (pcm_tx, mut rx) = broadcast::channel(4096);
        let mut host = ChannelHost::build(
            DEVICE_RATE,
            CENTER,
            &settings,
            sinks(pcm_tx, Arc::new(AtomicU64::new(0))),
            DecodedSink::null(),
        )
        .expect("host builds");
        let quiet = noise(DEVICE_RATE as usize / 2);
        let _ = run(&mut host, &mut rx, &quiet);
        let stepped = host.sinks.pcm_pos.load(Ordering::Relaxed);
        let louder: Vec<Complex<f32>> = noise(DEVICE_RATE as usize)
            .iter()
            .map(|sample| sample * 10.0)
            .collect();
        let after = run(&mut host, &mut rx, &louder);
        assert_silence_after_settle(&after, stepped + 28_800, "wfm noise after a step");
    }

    #[test]
    fn channel_filter_prevents_adjacent_capture() {
        let (mut host, mut rx) = host(&nfm_settings(sdrmm_wire::Squelch::Off));
        let deviation = 2_500.0;
        let mut phase = 0.0f64;
        let wanted: Vec<Complex<f32>> = (0..96_000)
            .map(|k| {
                phase += TAU * deviation * (TAU * 1_000.0 * f64::from(k) / RATE).cos() / RATE;
                Complex::from_polar(1.0, phase as f32)
            })
            .collect();
        let interferer = tone(15_000.0, 2.0, 96_000);
        let input: Vec<Complex<f32>> = wanted.iter().zip(&interferer).map(|(a, b)| a + b).collect();

        let mut audio: Vec<f32> = Vec::new();
        for chunk in input.chunks(BLOCK) {
            host.process_and_flush(chunk, CENTER);
            while let Ok(block) = rx.try_recv() {
                if let PcmPayload::Samples(samples) = block.payload {
                    audio.extend_from_slice(&samples);
                }
            }
        }
        let window = &audio[48_000..96_000];
        let tone_power = goertzel_power(window, 1_000.0);
        let probes = [700.0, 1_500.0, 2_300.0].map(|f| goertzel_power(window, f));
        let mean = probes.iter().sum::<f64>() / probes.len() as f64;
        assert!(
            tone_power > 10.0 * mean,
            "adjacent capture: tone {tone_power:.3e} vs probe mean {mean:.3e}"
        );
    }

    #[test]
    fn pcm_stamps_are_contiguous_across_rebuild() {
        let (pcm_tx, mut rx) = broadcast::channel(4096);
        let pos = Arc::new(AtomicU64::new(0));
        let settings = nfm_settings(sdrmm_wire::Squelch::Off);
        let mut host = ChannelHost::build(
            RATE,
            CENTER,
            &settings,
            sinks(pcm_tx.clone(), pos.clone()),
            DecodedSink::null(),
        )
        .expect("host");
        let input = tone(1_000.0, 0.5, 24_000);
        for chunk in input.chunks(BLOCK) {
            host.process_and_flush(chunk, CENTER);
        }
        let mut host = ChannelHost::build(
            RATE,
            CENTER,
            &settings,
            sinks(pcm_tx, pos),
            DecodedSink::null(),
        )
        .expect("rebuilt host");
        for chunk in input.chunks(BLOCK) {
            host.process_and_flush(chunk, CENTER);
        }

        let mut expected = 0u64;
        let mut seen = 0usize;
        while let Ok(block) = rx.try_recv() {
            assert_eq!(block.start_frame, expected, "stamp gap at block {seen}");
            let frames = match &block.payload {
                PcmPayload::Samples(s) => s.len() / usize::from(block.channels),
                PcmPayload::Silence(n) => *n,
            };
            expected += frames as u64;
            seen += 1;
        }
        assert_eq!(
            expected, 48_000,
            "both hosts' PCM must be stamped end to end"
        );
    }

    #[test]
    fn pcm_stamps_are_contiguous_across_a_layout_change() {
        const WFM_RATE: f64 = 240_000.0;
        let (pcm_tx, mut rx) = broadcast::channel(4096);
        let pos = Arc::new(AtomicU64::new(0));
        let wfm = |stereo: bool| ChannelSettings {
            frequency_hz: CENTER,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new(
                "wfm",
                &WfmParams {
                    deemphasis_us: 50.0,
                    stereo,
                },
            )
            .expect("wfm settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        };
        let input = tone(1_000.0, 0.5, 48_000);
        let mut expected = 0u64;
        let mut layouts = Vec::new();
        for stereo in [true, false] {
            let mut host = ChannelHost::build(
                WFM_RATE,
                CENTER,
                &wfm(stereo),
                sinks(pcm_tx.clone(), pos.clone()),
                DecodedSink::null(),
            )
            .expect("host");
            for chunk in input.chunks(BLOCK) {
                host.process_and_flush(chunk, CENTER);
            }
            while let Ok(block) = rx.try_recv() {
                assert_eq!(
                    block.start_frame, expected,
                    "stamp gap while stereo is {stereo}"
                );
                let frames = match &block.payload {
                    PcmPayload::Samples(s) => s.len() / usize::from(block.channels),
                    PcmPayload::Silence(n) => *n,
                };
                expected += frames as u64;
                layouts.push(block.channels);
            }
        }
        assert_eq!(layouts.first(), Some(&2), "the stream did not start stereo");
        assert_eq!(layouts.last(), Some(&1), "the layout never followed");
        assert!(expected > 0, "no PCM to judge");
    }

    #[test]
    fn a_decoder_change_orders_queued_pcm_without_inheriting_iq_positions() {
        let (pcm_tx, mut received) = broadcast::channel(4096);
        let pos = Arc::new(AtomicU64::new(0));
        let mut settings = nfm_settings(sdrmm_wire::Squelch::Off);
        let mut previous = ChannelHost::build(
            RATE,
            CENTER,
            &settings,
            sinks(pcm_tx.clone(), pos.clone()),
            DecodedSink::null(),
        )
        .unwrap();
        let input = tone(1000.0, 0.5, BLOCK);
        for index in 0..5 {
            previous.process_at(&input, (index * BLOCK) as u64, CENTER);
        }
        assert_eq!(previous.baseband_pos, (5 * BLOCK) as u64);
        settings.params =
            ChannelParams::of(&sdrmm_channels::AmParams::default()).expect("am settings");
        let mut next = ChannelHost::build(
            RATE,
            CENTER,
            &settings,
            sinks(pcm_tx, pos),
            DecodedSink::null(),
        )
        .unwrap();
        next.follow(&mut previous);
        assert_eq!(next.baseband_pos, 0);
        let retirement = std::thread::spawn(move || drop(previous));
        for index in 5..10 {
            next.process_at(&input, (index * BLOCK) as u64, CENTER);
        }
        retirement.join().unwrap();
        next.publisher.queue.flush();
        let mut expected = 0;
        while let Ok(block) = received.try_recv() {
            assert_eq!(block.start_frame, expected);
            let PcmPayload::Samples(samples) = block.payload else {
                panic!("PCM");
            };
            expected += samples.len() as u64 / u64::from(block.channels);
        }
        assert_eq!(expected, (10 * BLOCK) as u64);
    }

    #[test]
    fn a_decoder_change_keeps_the_transmit_feed() {
        let shared = Arc::new(crate::transmit::TxShared::default());
        let (tap, held) = crate::transmit::feed_for_tests(RATE, &shared);
        let (mut previous, _pcm) = host(&nfm_settings(sdrmm_wire::Squelch::Off));
        assert!(previous.set_transmit_feed(Some(tap)).is_none());
        let (mut next, _next_pcm) = host(&am_settings(sdrmm_wire::Squelch::Off));
        next.follow(&mut previous);
        drop(previous);
        assert!(next.transmit_feed.is_some());
        assert!(held(), "the transmitter lost its feed");
    }

    #[test]
    fn a_decimating_channel_filter_runs_the_front_end_at_its_wide_rate() {
        const DEVICE_RATE: f64 = 1_920_000.0;
        const OFFSET_HZ: f64 = 150_000.0;
        let settings = ChannelSettings {
            frequency_hz: CENTER + OFFSET_HZ,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new(
                "wfm",
                &WfmParams {
                    stereo: false,
                    ..WfmParams::default()
                },
            )
            .expect("wfm settings"),
            blanker: NoiseBlankerSettings {
                enabled: true,
                threshold: 4.0,
            },
            if_filter: IfFilter {
                enabled: true,
                low_hz: Some(-90_000.0),
                high_hz: Some(90_000.0),
                notches: Vec::new(),
            },
        };
        let (pcm_tx, mut pcm_rx) = broadcast::channel::<PcmBlock>(4096);
        let mut host = ChannelHost::build(
            DEVICE_RATE,
            CENTER,
            &settings,
            sinks(pcm_tx, Arc::new(AtomicU64::new(0))),
            DecodedSink::null(),
        )
        .expect("host");
        let wide = iq_capacity(2.0 * host.input_rate, DEVICE_RATE);
        assert!(
            host.scratch.capacity() >= wide,
            "the wide buffer was sized for the decoder"
        );
        let mut phase = 0.0f64;
        let iq: Vec<Complex<f32>> = (0..DEVICE_RATE as usize)
            .map(|k| {
                let audio = (TAU * 1_000.0 * k as f64 / DEVICE_RATE).sin();
                phase += TAU * (OFFSET_HZ + 75_000.0 * 0.5 * audio) / DEVICE_RATE;
                Complex::from_polar(0.5, phase.rem_euclid(TAU) as f32)
            })
            .collect();
        let mut audio = Vec::new();
        for block in iq.chunks(dsp_block_len(DEVICE_RATE)) {
            host.process_and_flush(block, CENTER);
            while let Ok(pcm) = pcm_rx.try_recv() {
                if let PcmPayload::Samples(samples) = pcm.payload {
                    audio.extend_from_slice(&samples);
                }
            }
        }
        let capacity = host.scratch.capacity();
        host.process_and_flush(&iq[..dsp_block_len(DEVICE_RATE)], CENTER);
        assert_eq!(
            host.scratch.capacity(),
            capacity,
            "a full block regrew the wide buffer"
        );
        let settled = &audio[audio.len() / 2..];
        let at = |hz: f64| {
            let (re, im) = settled
                .iter()
                .enumerate()
                .fold((0.0, 0.0), |(re, im), (k, &x)| {
                    let p = TAU * hz * k as f64 / f64::from(AUDIO_RATE);
                    (re + f64::from(x) * p.cos(), im + f64::from(x) * p.sin())
                });
            (re * re + im * im).sqrt()
        };
        assert!(
            at(1_000.0) > 100.0 * at(1_500.0),
            "the tone did not come through"
        );
    }

    #[test]
    fn analog_media_publication_does_not_allocate_on_the_dsp_thread() {
        for rate in [240_000.0, 8_000_000.0, 20_000_000.0] {
            for kind in ["am", "nfm", "wfm", "ssb"] {
                let settings =
                    sdrmm_decoder::default_settings(kind).expect("registered analog channel");
                let (pcm_tx, _pcm_rx) = broadcast::channel(128);
                let media = sinks(pcm_tx, Arc::new(AtomicU64::new(0)));
                let _iq_rx = media.iq_tx.subscribe();
                let mut host =
                    ChannelHost::build(rate, CENTER, &settings, media, DecodedSink::null())
                        .expect("host");
                let input = vec![Complex::new(0.25, 0.1); dsp_block_len(rate)];
                for _ in 0..128 {
                    host.process_and_flush(&input, CENTER);
                }
                for _ in 0..128 {
                    sdrmm_test_support::assert_no_alloc(kind, || host.process(&input, CENTER));
                    host.publisher.queue.flush();
                }
            }
        }
    }

    #[test]
    fn the_receive_chain_runs_well_ahead_of_realtime_at_a_radios_rate() {
        const DEVICE_RATE: f64 = 2_400_000.0;
        const MTU: usize = 131_072;
        const SECONDS: f64 = 2.0;
        const MIN_FACTOR: f64 = 3.0;

        let settings = ChannelSettings {
            frequency_hz: CENTER + 250_000.0,
            squelch: sdrmm_wire::Squelch::Off,
            params: ChannelParams::new("wfm", &sdrmm_channels::WfmParams::default())
                .expect("wfm settings"),
            blanker: Default::default(),
            if_filter: Default::default(),
        };
        let (pcm_tx, mut pcm_rx) = broadcast::channel::<PcmBlock>(4096);
        let mut host = ChannelHost::build(
            DEVICE_RATE,
            CENTER,
            &settings,
            sinks(pcm_tx, Arc::new(AtomicU64::new(0))),
            DecodedSink::null(),
        )
        .expect("host builds");
        let block: Vec<Complex<f32>> = (0..MTU)
            .map(|k| {
                let p = TAU * 0.13 * k as f64;
                Complex::new(p.cos() as f32 * 0.4, p.sin() as f32 * 0.4)
            })
            .collect();

        let blocks = (DEVICE_RATE * SECONDS / MTU as f64) as usize;
        let start = std::time::Instant::now();
        for _ in 0..blocks {
            host.process(&block, CENTER);
            while pcm_rx.try_recv().is_ok() {}
        }
        let factor = SECONDS / start.elapsed().as_secs_f64();
        assert!(
            factor > MIN_FACTOR,
            "wfm at {DEVICE_RATE} S/s ran at {factor:.1}x realtime, under the {MIN_FACTOR}x floor"
        );
    }

    #[test]
    fn a_decoder_holds_its_frequency_while_the_radio_moves_under_it() {
        const DEVICE_RATE: f64 = 240_000.0;
        let mut settings = nfm_settings(sdrmm_wire::Squelch::Off);
        settings.frequency_hz = CENTER + 50_000.0;
        let (pcm_tx, _pcm_rx) = broadcast::channel(4096);
        let mut built = sinks(pcm_tx, Arc::new(AtomicU64::new(0)));
        let (iq_tx, mut iq_rx) = broadcast::channel(64);
        built.iq_tx = iq_tx;
        let mut host =
            ChannelHost::build(DEVICE_RATE, CENTER, &settings, built, DecodedSink::null())
                .expect("host builds");

        let carrier = |offset_hz: f64| -> Vec<Complex<f32>> {
            (0..crate::iq::IQ_BLOCK_SAMPLES * 40)
                .map(|k| {
                    let p = TAU * offset_hz * k as f64 / DEVICE_RATE;
                    Complex::new(p.cos() as f32 * 0.5, p.sin() as f32 * 0.5)
                })
                .collect()
        };
        let run = |host: &mut ChannelHost, input: &[Complex<f32>], center_hz: f64| {
            for block in input.chunks(DSP_BLOCK) {
                host.process_and_flush(block, center_hz);
            }
        };

        run(&mut host, &carrier(50_000.0), CENTER);
        assert_eq!(
            drain(&mut iq_rx).last().map(|burst| burst.center_hz),
            Some(CENTER + 50_000.0),
            "the tap did not name the frequency the decoder was set to"
        );

        run(&mut host, &carrier(25_000.0), CENTER + 25_000.0);
        assert_eq!(
            drain(&mut iq_rx).last().map(|burst| burst.center_hz),
            Some(CENTER + 50_000.0),
            "the decoder drifted with the radio instead of holding its frequency"
        );

        run(&mut host, &carrier(0.0), CENTER + 5_000_000.0);
        assert!(
            drain(&mut iq_rx).is_empty(),
            "a radio tuned right off the decoder still produced baseband"
        );

        run(&mut host, &carrier(50_000.0), CENTER);
        assert_eq!(
            drain(&mut iq_rx).last().map(|burst| burst.center_hz),
            Some(CENTER + 50_000.0),
            "the decoder did not come back when the radio returned over it"
        );
    }

    fn drain(rx: &mut broadcast::Receiver<crate::iq::IqBlock>) -> Vec<crate::iq::IqBlock> {
        let mut bursts = Vec::new();
        while let Ok(burst) = rx.try_recv() {
            bursts.push(burst);
        }
        bursts
    }

    #[test]
    fn the_baseband_tap_carries_the_channel_down_converted() {
        let mut settings = nfm_settings(sdrmm_wire::Squelch::Off);
        settings.frequency_hz = CENTER + 3_000.0;
        let (mut host, mut rx) = tapped_host(&settings);

        let input = tone(3_000.0, 0.5, crate::iq::IQ_BLOCK_SAMPLES * 4);
        for block in input.chunks(BLOCK) {
            host.process_and_flush(block, CENTER);
        }

        let burst = rx.try_recv().expect("a subscribed tap sends bursts");
        assert_eq!(burst.samples.len(), crate::iq::IQ_BLOCK_SAMPLES);
        assert_eq!(
            burst.center_hz, 100_003_000.0,
            "the tap names the absolute centre"
        );
        assert_eq!(burst.sample_rate, RATE as f32);

        let tail = &burst.samples[burst.samples.len() / 2..];
        let mean: Complex<f32> = tail.iter().sum::<Complex<f32>>() / tail.len() as f32;
        let power: f32 = tail.iter().map(|s| s.norm()).sum::<f32>() / tail.len() as f32;
        assert!(
            mean.norm() > power * 0.9,
            "tap output is not at baseband: |mean| {:.4} against mean |s| {power:.4}",
            mean.norm()
        );
    }

    #[test]
    fn the_baseband_tap_keeps_running_through_a_closed_squelch() {
        let (mut host, mut rx) =
            tapped_host(&nfm_settings(sdrmm_wire::Squelch::Manual { level_db: 0.0 }));

        let input = tone(0.0, 1e-6, crate::iq::IQ_BLOCK_SAMPLES * 4);
        for block in input.chunks(BLOCK) {
            host.process_and_flush(block, CENTER);
        }

        assert!(
            rx.try_recv().is_ok(),
            "the tap went quiet with the audio instead of showing the closed channel"
        );
    }

    #[test]
    fn an_unwatched_tap_sends_nothing() {
        let (mut host, _pcm) = host(&nfm_settings(sdrmm_wire::Squelch::Off));
        let mut rx = host.sinks.iq_tx.subscribe();
        drop(rx);
        rx = host.sinks.iq_tx.subscribe();
        drop(rx);

        let input = tone(0.0, 0.5, crate::iq::IQ_BLOCK_SAMPLES * 4);
        for block in input.chunks(BLOCK) {
            host.process_and_flush(block, CENTER);
        }
        assert_eq!(host.sinks.iq_tx.receiver_count(), 0);
        assert!(host.sinks.iq_tx.subscribe().try_recv().is_err());
    }

    #[test]
    fn a_picture_is_wanted_only_while_someone_watches_it() {
        let (unwatched, _pcm) = host(&nfm_settings(sdrmm_wire::Squelch::Off));
        assert_eq!(unwatched.publisher.wanted() & VIDEO_WANTED, 0);
        let _viewer = unwatched.sinks.video_tx.subscribe();
        let watched = ChannelHost::build(
            RATE,
            CENTER,
            &nfm_settings(sdrmm_wire::Squelch::Off),
            unwatched.sinks.clone(),
            DecodedSink::null(),
        )
        .expect("host builds");
        assert_ne!(watched.publisher.wanted() & VIDEO_WANTED, 0);
    }

    fn blanked_nfm_settings() -> ChannelSettings {
        ChannelSettings {
            blanker: NoiseBlankerSettings {
                enabled: true,
                threshold: 4.0,
            },
            ..nfm_settings(sdrmm_wire::Squelch::Off)
        }
    }

    fn fm_tone(f_mod: f64, deviation_hz: f64, len: usize) -> Vec<Complex<f32>> {
        let mut phase = 0.0f64;
        (0..len)
            .map(|k| {
                phase += TAU * deviation_hz * (TAU * f_mod * k as f64 / RATE).cos() / RATE;
                Complex::from_polar(1.0, phase as f32)
            })
            .collect()
    }

    fn samples(blocks: &[PcmBlock]) -> Vec<f32> {
        blocks
            .iter()
            .flat_map(|block| match &block.payload {
                PcmPayload::Samples(pcm) => pcm.to_vec(),
                PcmPayload::Silence(n) => vec![0.0; *n],
            })
            .collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|&v| f64::from(v) * f64::from(v)).sum::<f64>() / x.len() as f64).sqrt() as f32
    }

    #[test]
    fn a_channel_without_a_blanker_leaves_its_audio_alone() {
        let input = fm_tone(1_000.0, 2_500.0, 48_000);
        let (mut plain, mut rx) = host(&nfm_settings(sdrmm_wire::Squelch::Off));
        let plain_audio = samples(&run(&mut plain, &mut rx, &input));
        let (mut blanked, mut rx) = host(&blanked_nfm_settings());
        let blanked_audio = samples(&run(&mut blanked, &mut rx, &input));
        assert_eq!(blanked_audio.len(), plain_audio.len());
        assert!(rms(&plain_audio[24_000..]) > 0.1);
    }

    #[test]
    fn the_blanker_cleans_impulses_before_the_channel_filter() {
        let mut input = fm_tone(1_000.0, 2_500.0, 96_000);
        for n in (1_000..input.len()).step_by(1_000) {
            input[n] = Complex::new(6.0, 0.0);
        }

        let peak = |settings: &ChannelSettings| {
            let (mut host, mut rx) = tapped_host(settings);
            let mut worst = 0.0f32;
            for chunk in input.chunks(BLOCK) {
                host.process_and_flush(chunk, CENTER);
                while let Ok(block) = rx.try_recv() {
                    if block.timestamp < 8_192 {
                        continue;
                    }
                    worst = block.samples.iter().fold(worst, |m, s| m.max(s.norm()));
                }
            }
            worst
        };

        let dirty = peak(&nfm_settings(sdrmm_wire::Squelch::Off));
        assert!(dirty > 1.5, "the impulses never reached the demod: {dirty}");
        let clean = peak(&blanked_nfm_settings());
        assert!(
            clean < 1.3 && clean < 0.6 * dirty,
            "impulses survived into the demod: {dirty} -> {clean}"
        );
    }

    #[test]
    fn prepared_replacement_switches_a_stage_and_keeps_recording_positions() {
        let (mut host, mut rx) = host(&nfm_settings(sdrmm_wire::Squelch::Off));
        let quiet = fm_tone(1_000.0, 250.0, 96_000);
        run(&mut host, &mut rx, &quiet);
        let settings = blanked_nfm_settings();
        let mut replacement = ChannelHost::build(
            RATE,
            CENTER,
            &settings,
            host.sinks.clone(),
            DecodedSink::null(),
        )
        .expect("prepared host");
        replacement.inherit(&mut host);
        let before = host.sinks.pcm_pos.load(Ordering::Relaxed);
        host = replacement;
        let after = samples(&run(&mut host, &mut rx, &quiet));
        assert!(host.sinks.pcm_pos.load(Ordering::Relaxed) > before);
        assert!(!after.is_empty());
        assert!(host.blanker.is_some(), "the replacement lost its blanker");
    }

    #[test]
    fn a_doppler_steer_follows_the_carrier_without_moving_the_decoder() {
        let (mut host, _rx) = host(&nfm_settings(sdrmm_wire::Squelch::Off));
        host.steer(Doppler {
            shift_hz: 3_000.0,
            rate_hz_s: 0.0,
        });
        assert_eq!(host.offset_hz, 3_000.0);
        assert_eq!(
            host.frequency_hz, CENTER,
            "the tuned frequency stays the published one"
        );
        host.process_and_flush(&tone(0.0, 0.1, BLOCK), CENTER);
        assert_eq!(
            f64::from_bits(host.sinks.shift_hz.load(Ordering::Relaxed)),
            3_000.0,
            "the shift is published as live state"
        );
    }

    #[test]
    fn a_doppler_ramp_glides_between_updates_and_stops_when_they_do() {
        let (mut host, _rx) = host(&nfm_settings(sdrmm_wire::Squelch::Off));
        host.steer(Doppler {
            shift_hz: 0.0,
            rate_hz_s: -100.0,
        });
        let second = RATE as usize;
        host.process_and_flush(&tone(0.0, 0.1, second), CENTER);
        assert!((host.offset_hz + 100.0).abs() < 1.0, "{}", host.offset_hz);
        host.process_and_flush(&tone(0.0, 0.1, 3 * second), CENTER);
        assert!(
            (host.offset_hz + 100.0 * DOPPLER_RAMP_S).abs() < 1.0,
            "a silent tracker must not steer forever: {}",
            host.offset_hz
        );
    }

    #[test]
    fn a_doppler_steer_off_the_window_mutes_and_back_on_restores() {
        let (mut host, _rx) = host(&nfm_settings(sdrmm_wire::Squelch::Off));
        host.steer(Doppler {
            shift_hz: 40_000.0,
            rate_hz_s: 0.0,
        });
        assert!(!host.in_band);
        host.steer(Doppler::default());
        assert!(host.in_band);
        assert_eq!(host.offset_hz, 0.0);
    }

    #[derive(Default)]
    struct Probe {
        retuned: Arc<AtomicU32>,
        panics: Arc<AtomicBool>,
        cut: Option<DecoderEvent>,
    }

    impl Channel for Probe {
        fn apply(
            &mut self,
            _settings: ChannelSettings,
            _out: &mut ChannelOutputs,
        ) -> Result<(), ChannelError> {
            Ok(())
        }

        fn retuned(&mut self, out: &mut ChannelOutputs) {
            self.retuned.fetch_add(1, Ordering::Relaxed);
            out.events.extend(self.cut.take());
        }

        fn process(&mut self, _iq: &[Complex<f32>], out: &mut ChannelOutputs) {
            out.reject(1);
            assert!(
                !self.panics.load(Ordering::Relaxed),
                "a frame the parser never expected"
            );
        }
    }

    fn cut_short() -> DecoderEvent {
        DecoderEvent::of(&sdrmm_channels::RttyText {
            text: "cut short".to_owned(),
        })
    }

    type Published = std::sync::mpsc::Receiver<RawDecoded>;

    /// A sink whose events and statuses come out of the receiver.
    fn listened() -> (DecodedSink, Published) {
        let (tx, published) = std::sync::mpsc::sync_channel(16);
        let (image_tx, _images) = std::sync::mpsc::sync_channel(16);
        let dropped = Arc::new(AtomicU64::new(0));
        let sink = DecodedSink::new(tx, image_tx, dropped, None, (0, 0));
        (sink, published)
    }

    /// An NFM host on `decoded` whose decoder is a probe with something open.
    fn cutting_host(decoded: DecodedSink) -> Box<ChannelHost> {
        let (pcm_tx, _pcm) = broadcast::channel(4096);
        let mut host = ChannelHost::build(
            RATE,
            CENTER,
            &nfm_settings(sdrmm_wire::Squelch::Off),
            sinks(pcm_tx, Arc::new(AtomicU64::new(0))),
            decoded,
        )
        .expect("host builds");
        host.rx = Box::new(Probe {
            cut: Some(cut_short()),
            ..Probe::default()
        });
        host
    }

    fn events(published: &Published) -> Vec<DecoderEvent> {
        published
            .try_iter()
            .filter_map(|raw| match raw.out {
                Decoded::Event(event) => Some(event),
                Decoded::Status(_) => None,
            })
            .collect()
    }

    #[test]
    fn what_a_retune_cuts_short_goes_out_with_the_next_block() {
        let (decoded, published) = listened();
        let mut host = cutting_host(decoded);

        host.retune(CENTER + 10_000.0, None);
        await_spare(&host);
        host.process_and_flush(&tone(0.0, 0.1, BLOCK), CENTER);
        assert!(!host.renewing, "a fresh decoder took over");
        assert_eq!(events(&published), vec![cut_short()]);
    }

    #[test]
    fn what_a_settings_change_cuts_short_goes_out_with_the_new_hosts_first_block() {
        for keeps_state in [false, true] {
            let (decoded, published) = listened();
            let mut host = cutting_host(decoded.clone());
            host.process_and_flush(&tone(0.0, 0.1, BLOCK), CENTER);
            let mut replacement = ChannelHost::build(
                RATE,
                CENTER,
                &blanked_nfm_settings(),
                host.sinks.clone(),
                decoded,
            )
            .expect("prepared host");
            if keeps_state {
                replacement.inherit(&mut host);
            } else {
                replacement.follow(&mut host);
            }
            assert!(events(&published).is_empty(), "nothing goes out early");
            drop(host);
            replacement.process_and_flush(&tone(0.0, 0.1, BLOCK), CENTER);
            assert_eq!(events(&published), vec![cut_short()], "{keeps_state}");
            assert_eq!(
                replacement.sinks.rejected.load(Ordering::Relaxed),
                1,
                "what the old decoder booked lost is counted once"
            );
        }
    }

    #[test]
    fn what_the_end_of_a_source_cuts_short_goes_out_at_once() {
        let (decoded, published) = listened();
        let mut host = cutting_host(decoded);
        host.process_at(&tone(0.0, 0.1, BLOCK), 0, CENTER);
        host.publisher.queue.flush();
        assert!(events(&published).is_empty());

        host.ended();
        host.publisher.queue.flush();
        assert_eq!(events(&published), vec![cut_short()]);
        host.ended();
        host.publisher.queue.flush();
        assert!(events(&published).is_empty(), "an end is told once");
    }

    #[test]
    fn a_jump_in_the_input_hands_out_what_it_cuts_short() {
        let (decoded, published) = listened();
        let mut host = cutting_host(decoded);
        let block = tone(0.0, 0.1, BLOCK);
        host.process_at(&block, 0, CENTER);
        host.publisher.queue.flush();
        assert!(events(&published).is_empty());

        await_spare(&host);
        host.process_at(&block, 8 * BLOCK as u64, CENTER);
        host.publisher.queue.flush();
        assert_eq!(events(&published), vec![cut_short()]);
    }

    #[test]
    fn a_crash_keeps_what_a_retune_handed_out_before_it() {
        let (decoded, published) = listened();
        let mut host = cutting_host(decoded);
        host.retune = Retune::Keeps("a probe that crashes on its next block");
        host.rx = Box::new(Probe {
            cut: Some(cut_short()),
            panics: Arc::new(AtomicBool::new(true)),
            ..Probe::default()
        });

        host.retune(CENTER + 10_000.0, None);
        host.process_and_flush(&tone(0.0, 0.1, BLOCK), CENTER);
        assert!(host.renewing, "the broken decoder is due to be replaced");
        assert_eq!(events(&published), vec![cut_short()]);
        assert_eq!(host.sinks.skipped.load(Ordering::Relaxed), 1);
        assert_eq!(
            host.sinks.rejected.load(Ordering::Relaxed),
            0,
            "what the crashed block booked goes with it"
        );
    }

    #[test]
    fn a_decoder_that_crashes_while_cut_short_is_replaced() {
        struct Brittle;
        impl Channel for Brittle {
            fn apply(
                &mut self,
                _settings: ChannelSettings,
                _out: &mut ChannelOutputs,
            ) -> Result<(), ChannelError> {
                Ok(())
            }

            fn retuned(&mut self, out: &mut ChannelOutputs) {
                out.events.push(cut_short());
                panic!("a picture the decoder never closed");
            }

            fn process(&mut self, _iq: &[Complex<f32>], _out: &mut ChannelOutputs) {}
        }
        let (decoded, published) = listened();
        let mut host = cutting_host(decoded);
        host.rx = Box::new(Brittle);
        host.process_and_flush(&tone(0.0, 0.1, BLOCK), CENTER);

        host.retune(CENTER + 10_000.0, None);
        assert!(host.renewing);
        await_spare(&host);
        host.process_and_flush(&tone(0.0, 0.1, BLOCK), CENTER);
        assert!(!host.renewing, "a fresh decoder took over");
        assert!(
            events(&published).is_empty(),
            "half a hand-out goes nowhere"
        );
    }

    #[test]
    fn a_fresh_decoder_grows_nothing_on_its_first_block() {
        let settings = nfm_settings(sdrmm_wire::Squelch::Off);
        let (mut host, _rx) = host(&settings);
        let len = dsp_block_len(RATE);
        let block = tone(1200.0, 0.5, len);
        sdrmm_test_support::assert_no_alloc("a new channel's first block", || {
            host.process_at(&block, 0, CENTER);
        });
        host.publisher.queue.flush();

        let mut tuned = settings;
        tuned.frequency_hz = CENTER + 5_000.0;
        let fresh = ChannelHost::retuned_decoder(&tuned, RATE).expect("a fresh decoder");
        assert!(fresh.is_some(), "nfm starts fresh after a retune");
        let mut retired = None;
        sdrmm_test_support::assert_no_alloc("a retune that brings its decoder", || {
            retired = host.retune(tuned.frequency_hz, fresh);
        });
        assert!(retired.is_some(), "the decoder it replaced is retired");
        sdrmm_test_support::assert_no_alloc("the first block of the decoder it brought", || {
            host.process_at(&block, len as u64, CENTER);
        });
        host.publisher.queue.flush();
        assert!(!host.renewing);
    }

    #[test]
    fn every_move_under_the_decoder_tells_it_it_was_retuned() {
        let (mut host, _rx) = host(&nfm_settings(sdrmm_wire::Squelch::Off));
        host.retune = Retune::Keeps("a probe counts its retunes");
        let probe = Probe::default();
        let retuned = probe.retuned.clone();
        host.rx = Box::new(probe);
        let count = || retuned.load(Ordering::Relaxed);

        host.retune(CENTER + 10_000.0, None);
        assert_eq!(count(), 1, "a scan step");
        host.retune(CENTER + 10_000.0, None);
        assert_eq!(count(), 1, "standing still is no retune");

        host.process_and_flush(&tone(0.0, 0.1, BLOCK), CENTER + 5_000.0);
        assert_eq!(count(), 2, "the radio moved under the decoder");

        host.steer(Doppler {
            shift_hz: 40_000.0,
            rate_hz_s: 0.0,
        });
        assert_eq!(count(), 2, "a decoder off the window is not moved");
        host.steer(Doppler {
            shift_hz: 1_000.0,
            rate_hz_s: 0.0,
        });
        assert_eq!(count(), 3, "doppler brought it back on the window");
    }

    #[test]
    fn a_radio_back_on_the_same_centre_starts_a_fresh_decoder() {
        let (decoded, published) = listened();
        let mut host = cutting_host(decoded);
        let probe = Probe {
            cut: Some(cut_short()),
            ..Probe::default()
        };
        let retuned = probe.retuned.clone();
        host.rx = Box::new(probe);
        let block = tone(0.0, 0.1, BLOCK);
        host.process_and_flush(&block, CENTER);
        host.process_and_flush(&block, CENTER + 1_000_000.0);
        assert!(!host.in_band);
        assert!(events(&published).is_empty());

        await_spare(&host);
        host.process_and_flush(&block, CENTER);
        assert!(host.in_band);
        assert_eq!(retuned.load(Ordering::Relaxed), 1);
        assert!(!host.renewing);
        assert_eq!(host.sinks.rejected.load(Ordering::Relaxed), 1);
        assert_eq!(events(&published), vec![cut_short()]);
        host.process_and_flush(&block, CENTER);
        assert_eq!(
            retuned.load(Ordering::Relaxed),
            1,
            "standing still is no move"
        );
    }

    #[test]
    fn a_panicking_decoder_loses_its_block_and_a_fresh_one_takes_over() {
        let (mut host, mut pcm) = host(&nfm_settings(sdrmm_wire::Squelch::Off));
        host.rx = Box::new(Probe {
            panics: Arc::new(AtomicBool::new(true)),
            ..Probe::default()
        });
        let block = tone(1200.0, 0.5, BLOCK);

        host.process_at(&block, 0, CENTER);
        host.publisher.queue.flush();
        assert!(host.renewing, "the broken decoder is due to be replaced");
        assert_eq!(host.sinks.skipped.load(Ordering::Relaxed), 1);
        let lost = pcm.try_recv().expect("the lost block still keeps time");
        let PcmPayload::Silence(frames) = lost.payload else {
            panic!("a lost block is silence");
        };

        host.process_at(&block, BLOCK as u64, CENTER);
        host.publisher.queue.flush();
        assert!(!host.renewing, "a fresh decoder took over");
        assert_eq!(
            pcm.try_recv().expect("the fresh decoder plays").start_frame,
            lost.start_frame + frames as u64
        );
    }

    #[test]
    fn a_published_loss_count_only_grows_through_a_crash_and_back_to_back_retunes() {
        let (mut host, _pcm) = host(&nfm_settings(sdrmm_wire::Squelch::Off));
        let built = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut maker = probe_spares(&mut host, built.clone());
        let panics = Arc::new(AtomicBool::new(false));
        host.rx = Box::new(Probe {
            panics: panics.clone(),
            ..Probe::default()
        });
        let block = tone(1200.0, 0.5, BLOCK);
        let mut index = 0;
        let mut published = Vec::new();
        let mut run = |host: &mut ChannelHost, blocks: usize| {
            for _ in 0..blocks {
                host.process_at(&block, index, CENTER);
                host.publisher.queue.flush();
                index += BLOCK as u64;
                published.push(host.sinks.rejected.load(Ordering::Relaxed));
            }
        };

        run(&mut host, 3);
        panics.store(true, Ordering::Relaxed);
        run(&mut host, 1);
        assert!(host.renewing, "the broken decoder is due to be replaced");
        run(&mut host, 1);
        assert!(!host.renewing, "the spare took over");
        maker.poll();
        host.retune(CENTER + 10_000.0, None);
        run(&mut host, 1);
        assert!(host.renewing, "no spare at the new frequency yet");
        maker.poll();
        host.retune(CENTER + 12_000.0, None);
        run(&mut host, 1);
        maker.poll();
        run(&mut host, 3);
        assert!(!host.renewing, "a spare at the new frequency took over");

        assert!(
            published.windows(2).all(|pair| pair[0] <= pair[1]),
            "{published:?}"
        );
        assert_eq!(
            published.last(),
            Some(&(3 + 1 + 3)),
            "every booked reject arrives once: {published:?}"
        );
        assert_eq!(
            host.sinks.skipped.load(Ordering::Relaxed),
            1 + 2,
            "the crashed block and the two waiting on a spare"
        );
        assert_eq!(
            *built.lock().expect("built"),
            [CENTER, CENTER, CENTER + 10_000.0, CENTER + 12_000.0],
            "each spare is built where the channel is tuned"
        );
    }

    /// Has `host` take its spares, probes, from a maker the test runs by hand, noting in `built`
    /// the frequency each was built for.
    fn probe_spares(
        host: &mut ChannelHost,
        built: Arc<std::sync::Mutex<Vec<f64>>>,
    ) -> crate::publishing::spare::SpareMaker {
        let (spare, maker) = crate::publishing::spare::spare(
            Box::new(move |frequency_hz| {
                built.lock().expect("built").push(frequency_hz);
                Ok(Box::new(Probe::default()))
            }),
            host.frequency_hz,
        )
        .expect("probe spare");
        host.publisher.spare = spare;
        maker
    }

    fn await_spare(host: &ChannelHost) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !host.publisher.spare.is_ready() {
            assert!(
                std::time::Instant::now() < deadline,
                "no spare at the new frequency"
            );
            std::thread::yield_now();
        }
    }

    #[test]
    fn a_spare_that_fails_to_build_waits_before_it_is_tried_again() {
        let builds = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let counted = builds.clone();
        let (mut spare, mut maker) = crate::publishing::spare::spare(
            Box::new(move |_| {
                if counted.fetch_add(1, Ordering::Relaxed) == 0 {
                    return Ok(Box::new(Probe::default()));
                }
                Err(sdrmm_decoder::ChannelError::InvalidSettings(
                    "no room".to_owned(),
                ))
            }),
            CENTER,
        )
        .expect("the first spare");
        let mut running: Box<dyn Channel> = Box::new(Probe::default());
        assert!(spare.take_over(&mut running));
        for _ in 0..100 {
            maker.poll();
        }
        assert_eq!(builds.load(Ordering::Relaxed), 2, "one failed build");
        spare.tune(CENTER + 10_000.0);
        maker.poll();
        assert_eq!(
            builds.load(Ordering::Relaxed),
            3,
            "a new frequency is tried at once"
        );
    }

    #[test]
    fn a_retune_swaps_in_a_fresh_decoder_without_allocating_on_the_dsp_thread() {
        let mut settings = nfm_settings(sdrmm_wire::Squelch::Off);
        settings.frequency_hz = CENTER + 5_000.0;
        let (mut host, _rx) = host(&settings);
        let block = tone(1200.0, 0.5, dsp_block_len(RATE));
        host.process_and_flush(&block, CENTER);
        let mut maker = probe_spares(&mut host, Arc::default());
        let heard_before: *const dyn Channel = &raw const *host.rx;
        sdrmm_test_support::assert_no_alloc("a retune on the dsp thread", || {
            host.retune(CENTER + 10_000.0, None);
        });
        maker.poll();
        sdrmm_test_support::assert_no_alloc("the swap on the dsp thread", || {
            host.process_at(&block, dsp_block_len(RATE) as u64, CENTER);
        });
        host.publisher.queue.flush();
        assert!(!host.renewing);
        assert!(
            !std::ptr::addr_eq(heard_before, &raw const *host.rx),
            "the decoder that heard the old frequency still runs"
        );

        let brought: Box<dyn Channel> = Box::new(Probe::default());
        let brought_at: *const dyn Channel = &raw const *brought;
        let mut retired = None;
        sdrmm_test_support::assert_no_alloc("a retune that brings its decoder", || {
            retired = host.retune(CENTER + 12_000.0, Some(brought));
        });
        assert!(
            retired.is_some(),
            "the decoder it replaced goes to be retired"
        );
        assert!(std::ptr::addr_eq(brought_at, &raw const *host.rx));
        sdrmm_test_support::assert_no_alloc("the first block after it", || {
            host.process_at(&block, 2 * dsp_block_len(RATE) as u64, CENTER);
        });
        host.publisher.queue.flush();
        assert!(
            !host.renewing,
            "a decoder that heard nothing yet needs no spare"
        );
    }

    #[test]
    fn a_decoder_that_keeps_its_state_stays_through_a_retune() {
        let (mut host, _rx) = host(&nfm_settings(sdrmm_wire::Squelch::Off));
        host.retune = Retune::Keeps("a probe");
        let probe = Probe::default();
        let retuned = probe.retuned.clone();
        host.rx = Box::new(probe);
        host.retune(CENTER + 10_000.0, None);
        host.process_and_flush(&tone(0.0, 0.1, BLOCK), CENTER);
        assert!(!host.renewing);
        host.retune(CENTER, None);
        assert_eq!(
            retuned.load(Ordering::Relaxed),
            2,
            "the same decoder heard both"
        );
    }
}
