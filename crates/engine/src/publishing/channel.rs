use std::{
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    time::{Duration, Instant},
};

use num_complex::Complex;
use sdrmm_decoder::{AUDIO_RATE, Channel, ChannelCtx, ChannelOutputs, VideoPicture};
use sdrmm_wire::ChannelSettings;
use tokio::sync::broadcast;

use super::{
    Publisher,
    spare::{Spare, spare},
};
use crate::{
    audio::{PcmBlock, PcmPayload},
    audio_recording::AudioTaps,
    iq::IqTap,
    recording::RecorderTap,
    runtime::{ChannelSinks, DecodedSink, dsp_block_len},
    symbols::SymbolBatcher,
    video::{Lent, VideoPacket},
};

pub(crate) const IQ_WANTED: u8 = 1;
pub(crate) const SYMBOLS_WANTED: u8 = 2;
pub(crate) const VIDEO_WANTED: u8 = 4;

const PUBLICATION_SLACK_S: f64 = 0.25;
const MIN_PUBLICATION_DEPTH: usize = 64;
const PUBLICATION_BUDGET_BYTES: usize = 8 << 20;
const BLOCK_SLACK: usize = 64;
const OVERFLOW_REPORT_EVERY: Duration = Duration::from_secs(1);

pub(crate) fn iq_capacity(input_rate: f64, device_rate: f64) -> usize {
    (dsp_block_len(device_rate) as f64 * input_rate / device_rate.max(1.0)).ceil() as usize
        + BLOCK_SLACK
}

/// What a decoder fed at `input_rate` off a radio at `device_rate` is told of its input.
pub(crate) fn decoder_ctx(input_rate: f64, device_rate: f64) -> ChannelCtx {
    ChannelCtx {
        input_rate,
        largest_block: iq_capacity(input_rate, device_rate),
    }
}

/// Outputs with room for one block of what a channel on `settings` plays and reports, so its
/// first block grows none.
pub(crate) fn block_outputs(device_rate: f64, settings: &ChannelSettings) -> ChannelOutputs {
    reserved_outputs(audio_capacity(
        device_rate,
        sdrmm_decoder::audio_channels(&settings.params),
    ))
}

fn reserved_outputs(pcm_capacity: usize) -> ChannelOutputs {
    let mut outputs = ChannelOutputs::default();
    outputs.audio_pcm.reserve(pcm_capacity);
    outputs.events.reserve(16);
    outputs
}

fn audio_capacity(device_rate: f64, channels: u8) -> usize {
    let frames = (dsp_block_len(device_rate) as f64 * f64::from(AUDIO_RATE) / device_rate.max(1.0))
        .ceil() as usize;
    (frames + BLOCK_SLACK) * usize::from(channels.max(1))
}

fn publication_depth(device_rate: f64, packet_bytes: usize) -> usize {
    let blocks_per_second = device_rate.max(1.0) / dsp_block_len(device_rate) as f64;
    let slack = (blocks_per_second * PUBLICATION_SLACK_S).ceil() as usize;
    let affordable = (PUBLICATION_BUDGET_BYTES / packet_bytes.max(1)).max(MIN_PUBLICATION_DEPTH);
    slack.clamp(MIN_PUBLICATION_DEPTH, affordable)
}

pub(crate) struct ChannelPacket {
    pub(crate) outputs: ChannelOutputs,
    pub(crate) iq: Vec<Complex<f32>>,
    pub(crate) iq_start: u64,
    pub(crate) input_len: usize,
    pub(crate) iq_wanted: bool,
    pub(crate) symbols_wanted: bool,
    pub(crate) audio_start: u64,
    pub(crate) silence: usize,
    pub(crate) channels: u8,
    pub(crate) frequency: f64,
    pub(crate) video_position: u64,
    pub(crate) recorder: Option<AudioTaps>,
    pub(crate) baseband_recorder: Option<RecorderTap>,
}

pub(crate) struct ChannelPublisher {
    pub(crate) queue: Publisher<ChannelPacket>,
    wanted: Arc<AtomicU8>,
    /// The decoder that takes over after a crash or a retune, built on the publisher thread.
    pub(crate) spare: Spare,
}

impl ChannelPublisher {
    pub(crate) fn new(
        rate: f64,
        device_rate: f64,
        settings: &ChannelSettings,
        sinks: ChannelSinks,
        decoded: DecodedSink,
    ) -> std::io::Result<Self> {
        let iq_capacity = iq_capacity(rate, device_rate);
        let pcm_capacity =
            audio_capacity(device_rate, sdrmm_decoder::audio_channels(&settings.params));
        let depth = publication_depth(
            device_rate,
            iq_capacity * size_of::<Complex<f32>>() + pcm_capacity * size_of::<f32>(),
        );
        let device_set = decoded.device_set();
        let channel = decoded.channel();
        let mut tuned = settings.clone();
        let (spare, mut maker) = spare(
            Box::new(move |frequency_hz| {
                tuned.frequency_hz = frequency_hz;
                sdrmm_decoder::create(decoder_ctx(rate, device_rate), &tuned)
            }),
            settings.frequency_hz,
        )
        .map_err(std::io::Error::other)?;
        let wanted = Arc::new(AtomicU8::new(subscriptions(&sinks)));
        let poll_wanted = wanted.clone();
        let poll_sinks = sinks.clone();
        let mut iq = IqTap::new(rate);
        let mut symbols = SymbolBatcher::new();
        let mut live = LiveView::default();
        let mut previous_end = 0;
        let metrics = sinks.publication.clone();
        let overflow = metrics.clone();
        let mut overflow_seen = 0u64;
        let mut overflow_at = Instant::now();
        let queue = Publisher::with_metrics(
            "sdrmm-publish",
            depth,
            || ChannelPacket {
                outputs: reserved_outputs(pcm_capacity),
                iq: Vec::with_capacity(iq_capacity),
                iq_start: 0,
                input_len: 0,
                iq_wanted: false,
                symbols_wanted: false,
                audio_start: 0,
                silence: 0,
                channels: 1,
                frequency: 0.0,
                video_position: 0,
                recorder: None,
                baseband_recorder: None,
            },
            move |packet| {
                if packet.iq_start != previous_end {
                    iq.reset();
                    symbols.reset();
                }
                previous_end = packet.iq_start + packet.input_len as u64;
                if packet.iq_wanted {
                    iq.push_at(
                        &packet.iq,
                        packet.iq_start,
                        rate as f32,
                        packet.frequency,
                        |block| {
                            let _ = sinks.iq_tx.send(block);
                        },
                    );
                } else {
                    iq.reset();
                }
                if packet.symbols_wanted {
                    symbols.push(&packet.outputs.symbols, |block| {
                        let _ = sinks.symbol_tx.send(block);
                    });
                } else {
                    symbols.reset();
                }
                publish_audio(packet, &sinks);
                if let Some(recorder) = packet.baseband_recorder.take() {
                    let _ = recorder.push(&packet.iq, packet.iq_start, packet.frequency);
                }
                for event in packet.outputs.events.drain(..) {
                    decoded.publish(packet.frequency, event);
                }
                if let Some(status) = packet.outputs.status.take() {
                    decoded.publish_status(packet.frequency, status);
                }
                live.publish(&sinks.video_tx, packet.video_position, &mut packet.outputs);
                for image in packet.outputs.drain_images() {
                    decoded.publish_image(packet.frequency, image);
                }
                packet.recorder = None;
                packet.outputs.reset();
                live.reclaim(&mut packet.outputs);
                packet.iq.clear();
            },
            move || {
                let now = overflow.dropped_total();
                if now != overflow_seen && overflow_at.elapsed() >= OVERFLOW_REPORT_EVERY {
                    overflow_at = Instant::now();
                    tracing::warn!(
                        dropped = now - overflow_seen,
                        total = now,
                        device_set,
                        channel,
                        "channel publication queue overflow: the publisher is behind"
                    );
                    overflow_seen = now;
                }
                poll_wanted.store(subscriptions(&poll_sinks), Ordering::Relaxed);
                maker.poll();
            },
            metrics,
        )?
        .in_batches();
        Ok(Self {
            queue,
            wanted,
            spare,
        })
    }

    pub(crate) fn wanted(&self) -> u8 {
        self.wanted.load(Ordering::Relaxed)
    }

    /// Swaps `rx` for the spare and wakes the publisher to build the next one.
    pub(crate) fn take_over(&mut self, rx: &mut Box<dyn Channel>) -> bool {
        let taken = self.spare.take_over(rx);
        self.queue.rouse();
        taken
    }

    /// Has the publisher build spares at `frequency_hz` from now on.
    pub(crate) fn tune(&mut self, frequency_hz: f64) {
        self.spare.tune(frequency_hz);
        self.queue.rouse();
    }
}

/// The live view of one channel: its pictures in order, lent to the viewers.
#[derive(Default)]
struct LiveView {
    seq: u32,
    lent: Lent,
}

impl LiveView {
    /// Sends what `outputs` shows on the live view, stamped `timestamp`.
    fn publish(
        &mut self,
        video: &broadcast::Sender<VideoPacket>,
        timestamp: u64,
        outputs: &mut ChannelOutputs,
    ) {
        outputs.drain_live(|picture| self.send(video, timestamp, picture));
    }

    fn send(
        &mut self,
        video: &broadcast::Sender<VideoPacket>,
        timestamp: u64,
        picture: VideoPicture,
    ) {
        let _ = video.send(VideoPacket {
            seq: self.seq,
            timestamp,
            picture: self.lent.lend(picture),
        });
        self.seq = self.seq.wrapping_add(1);
    }

    fn reclaim(&mut self, outputs: &mut ChannelOutputs) {
        self.lent.reclaim(outputs);
    }
}

fn subscriptions(sinks: &ChannelSinks) -> u8 {
    (u8::from(sinks.iq_tx.receiver_count() > 0) * IQ_WANTED)
        | (u8::from(sinks.symbol_tx.receiver_count() > 0) * SYMBOLS_WANTED)
        | (u8::from(sinks.video_tx.receiver_count() > 0) * VIDEO_WANTED)
}

fn publish_audio(packet: &ChannelPacket, sinks: &ChannelSinks) {
    let Some(payload) = audio_payload(&packet.outputs.audio_pcm, packet.silence, packet.channels)
    else {
        return;
    };
    let payload = if sinks.hushed.load(Ordering::Relaxed) {
        PcmPayload::Silence(frames_of(&payload, packet.channels))
    } else {
        payload
    };
    let block = PcmBlock {
        start_frame: packet.audio_start,
        channels: packet.channels,
        slot: packet.outputs.audio_slot,
        payload,
    };
    if let Some(recorder) = &packet.recorder {
        recorder.push(&block);
    }
    let _ = sinks.pcm_tx.send(block);
}

/// How many frames a payload carries, however it carries them: a hushed channel sends silence of
/// the same length, so a listener's clock keeps running while the call it repeats is heard once.
fn frames_of(payload: &PcmPayload, channels: u8) -> usize {
    match payload {
        PcmPayload::Silence(frames) => *frames,
        PcmPayload::Samples(samples) => samples.len() / usize::from(channels.max(1)),
    }
}

/// A decoder's own mute (a tone squelch, a call without its key) leaves exact zeros. They travel
/// as silence, so listeners, audio FX and recorders treat them like a closed squelch.
fn audio_payload(pcm: &[f32], silence: usize, channels: u8) -> Option<PcmPayload> {
    if pcm.is_empty() {
        return (silence > 0).then_some(PcmPayload::Silence(silence));
    }
    if pcm.iter().all(|&sample| sample == 0.0) {
        return Some(PcmPayload::Silence(
            pcm.len() / usize::from(channels.max(1)),
        ));
    }
    Some(PcmPayload::Samples(Arc::from(pcm)))
}

#[cfg(test)]
mod tests {
    use sdrmm_decoder::DecodedImage;

    use super::*;

    #[test]
    fn a_viewer_sees_the_redraws_then_the_finished_picture_and_hands_them_back() {
        let (video, mut viewer) = broadcast::channel(8);
        let mut live = LiveView::default();
        let mut outputs = ChannelOutputs::default();
        if let Some(picture) = outputs.show() {
            picture.draw_grey(1, 1, &[1]);
        }
        outputs.publish(DecodedImage {
            source: "probe".into(),
            mode: "Test".to_owned(),
            complete: true,
            lines: 2,
            picture: VideoPicture::grey(1, 2, &[2, 2]),
        });
        live.publish(&video, 7, &mut outputs);
        let seen: Vec<VideoPacket> = std::iter::from_fn(|| viewer.try_recv().ok()).collect();
        let shown: Vec<_> = seen
            .iter()
            .map(|packet| (packet.seq, packet.timestamp, packet.picture.height))
            .collect();
        assert_eq!(shown, [(0, 7, 1), (1, 7, 2)]);
        assert_eq!(outputs.images().len(), 1, "the image still goes out as one");
        let lent: Vec<_> = seen
            .iter()
            .map(|packet| packet.picture.luma.as_ptr())
            .collect();
        drop(seen);
        outputs.reset();
        live.reclaim(&mut outputs);
        let mut draw = || {
            outputs.show().map(|picture| {
                picture.planes(1, 1);
                picture.luma.as_ptr()
            })
        };
        let drawn = [draw(), draw()];
        assert!(
            lent.iter().all(|at| drawn.contains(&Some(*at))),
            "every picture the viewer let go of was drawn into again"
        );
    }

    #[test]
    fn a_decoders_own_mute_travels_as_silence() {
        assert!(matches!(
            audio_payload(&[0.0; 960], 0, 2),
            Some(PcmPayload::Silence(480))
        ));
        assert!(matches!(
            audio_payload(&[], 300, 1),
            Some(PcmPayload::Silence(300))
        ));
        assert!(audio_payload(&[], 0, 1).is_none());
        let mut heard = [0.0; 480];
        heard[479] = 0.01;
        assert!(matches!(
            audio_payload(&heard, 0, 1),
            Some(PcmPayload::Samples(samples)) if samples.len() == 480
        ));
    }

    #[test]
    fn published_audio_names_the_slot_it_came_on() {
        let (pcm_tx, mut heard) = broadcast::channel(4);
        let sinks = crate::runtime::test_sinks(pcm_tx, Arc::default());
        let mut outputs = ChannelOutputs::default();
        outputs.audio_pcm.resize(480, 0.5);
        outputs.audio_slot = Some(2);
        let packet = ChannelPacket {
            outputs,
            iq: Vec::new(),
            iq_start: 0,
            input_len: 0,
            iq_wanted: false,
            symbols_wanted: false,
            audio_start: 0,
            silence: 0,
            channels: 1,
            frequency: 0.0,
            video_position: 0,
            recorder: None,
            baseband_recorder: None,
        };
        publish_audio(&packet, &sinks);
        assert_eq!(heard.try_recv().expect("a block").slot, Some(2));
    }

    #[test]
    fn a_hushed_channel_sends_silence_of_the_same_length() {
        let (pcm_tx, mut heard) = broadcast::channel(4);
        let sinks = crate::runtime::test_sinks(pcm_tx, Arc::default());
        sinks.hushed.store(true, Ordering::Relaxed);
        let mut outputs = ChannelOutputs::default();
        outputs.audio_pcm.resize(480, 0.5);
        let packet = ChannelPacket {
            outputs,
            iq: Vec::new(),
            iq_start: 0,
            input_len: 0,
            iq_wanted: false,
            symbols_wanted: false,
            audio_start: 0,
            silence: 0,
            channels: 1,
            frequency: 0.0,
            video_position: 0,
            recorder: None,
            baseband_recorder: None,
        };

        publish_audio(&packet, &sinks);

        assert!(matches!(
            heard.try_recv().expect("a block").payload,
            PcmPayload::Silence(480)
        ));
    }

    fn slack_ms(device_rate: f64, depth: usize) -> f64 {
        depth as f64 * dsp_block_len(device_rate) as f64 / device_rate * 1000.0
    }

    fn depth_for(device_rate: f64, input_rate: f64, channels: u8) -> usize {
        let iq = iq_capacity(input_rate, device_rate);
        let pcm = audio_capacity(device_rate, channels);
        publication_depth(
            device_rate,
            iq * size_of::<Complex<f32>>() + pcm * size_of::<f32>(),
        )
    }

    #[test]
    fn a_fast_radio_buys_the_same_stall_slack_as_a_slow_one() {
        for (device_rate, input_rate) in [
            (20_000_000.0, 240_000.0),
            (8_000_000.0, 240_000.0),
            (10_000_000.0, 400_000.0),
            (2_400_000.0, 48_000.0),
            (960_000.0, 48_000.0),
        ] {
            let depth = depth_for(device_rate, input_rate, 2);
            assert!(
                slack_ms(device_rate, depth) >= 200.0,
                "{device_rate} Hz holds only {:.1} ms",
                slack_ms(device_rate, depth)
            );
        }
    }

    #[test]
    fn a_slow_radio_keeps_the_floor_rather_than_a_shallower_queue() {
        let depth = depth_for(250_000.0, 48_000.0, 1);
        assert_eq!(depth, MIN_PUBLICATION_DEPTH);
        assert!(slack_ms(250_000.0, depth) > 200.0);
    }

    #[test]
    fn the_pool_stays_inside_its_memory_budget() {
        for (device_rate, input_rate, channels) in [
            (20_000_000.0, 20_000_000.0, 2u8),
            (8_000_000.0, 240_000.0, 2),
            (10_000_000.0, 10_000_000.0, 2u8),
            (10_000_000.0, 400_000.0, 2),
            (2_048_000.0, 2_048_000.0, 2),
            (250_000.0, 48_000.0, 1),
        ] {
            let iq = iq_capacity(input_rate, device_rate);
            let pcm = audio_capacity(device_rate, channels);
            let packet_bytes = iq * size_of::<Complex<f32>>() + pcm * size_of::<f32>();
            let bytes = depth_for(device_rate, input_rate, channels) * packet_bytes;
            assert!(
                bytes <= PUBLICATION_BUDGET_BYTES.max(MIN_PUBLICATION_DEPTH * packet_bytes),
                "{device_rate} Hz pool is {bytes} bytes"
            );
        }
    }

    #[test]
    fn a_block_of_audio_fits_the_packet_it_is_swapped_into() {
        for (device_rate, channels) in [
            (20_000_000.0, 2u8),
            (10_000_000.0, 2),
            (8_000_000.0, 2),
            (2_400_000.0, 2),
            (250_000.0, 1),
        ] {
            let produced = (dsp_block_len(device_rate) as f64 * f64::from(AUDIO_RATE) / device_rate)
                .ceil() as usize
                * usize::from(channels);
            assert!(audio_capacity(device_rate, channels) >= produced);
        }
    }

    #[test]
    fn nonsense_rates_do_not_ask_for_an_impossible_pool() {
        assert_eq!(publication_depth(0.0, 1024), MIN_PUBLICATION_DEPTH);
        assert!(iq_capacity(48_000.0, 0.0) > 0);
        assert!(audio_capacity(0.0, 0) > 0);
    }
}
