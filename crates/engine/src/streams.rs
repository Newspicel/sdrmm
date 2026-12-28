use std::{
    borrow::Cow,
    collections::HashSet,
    sync::{Arc, atomic::Ordering},
};

use sdrmm_decoder::ChannelError;
use sdrmm_device::DeviceError;
use sdrmm_wire::{
    AudioFrom, AudioProcessing, AudioRoute, ChannelDescriptor, ChannelInfo, ChannelLevel,
    DeviceSetStatus, HuntSettings, HuntStatus, LaneLevel, PlaybackRequest, PlaybackStatus,
    ScanSettings, ScannerStatus, ServerEvent, SpectrumOverlap, StateScope,
};
use tokio::sync::broadcast;

use crate::{
    AudioPacket, BackgroundSpectrum, DspCommand, Engine, EngineError, IqBlock, OverlapClaim,
    PcmBlock, SpectrumSnapshot, SymbolBlock, VideoPacket,
    audio_fx::{AudioFxHub, FxSource},
    ended::Taken,
    hunt, lock_runtime,
    planning::{descriptor_for, plan_center},
    runtime::{ChannelHost, ScanPaceClaim},
    sample_rate_of, scanner,
    voices::{VoiceFx, VoicePath},
};

impl Engine {
    pub fn pipeline_health(&self) -> Vec<sdrmm_wire::PipelineQueue> {
        let (runtimes, mut queues): (Vec<_>, Vec<_>) = {
            let inner = self.lock();
            let runtimes = inner
                .device_sets
                .iter()
                .map(|(id, state)| (*id, state.runtime.clone()))
                .collect();
            let queues = inner
                .device_sets
                .iter()
                .flat_map(|(device_set, state)| {
                    state.channels.iter().filter_map(|channel| {
                        let media = state.media.get(&channel.id)?;
                        Some(sdrmm_wire::PipelineQueue {
                            device_set: *device_set,
                            stream: channel.stream,
                            channel: Some(channel.id),
                            stage: sdrmm_wire::PipelineStage::Channel,
                            health: media.sinks.publication.snapshot(),
                            eased: false,
                        })
                    })
                })
                .collect();
            (runtimes, queues)
        };
        for (id, runtime) in runtimes {
            queues.extend(lock_runtime(&runtime).queue_health(id));
        }
        queues
    }

    pub fn subscribe_audio(
        &self,
        ds: u32,
        ch: u32,
    ) -> Result<broadcast::Receiver<AudioPacket>, EngineError> {
        let inner = self.lock();
        let state = inner
            .device_sets
            .get(&ds)
            .ok_or(EngineError::DeviceSetNotFound(ds))?;
        let handle = state
            .media
            .get(&ch)
            .ok_or(EngineError::ChannelNotFound(ch, ds))?;
        Ok(handle.audio_tx.subscribe())
    }

    pub fn subscribe_pcm(
        &self,
        ds: u32,
        ch: u32,
    ) -> Result<broadcast::Receiver<PcmBlock>, EngineError> {
        let inner = self.lock();
        let state = inner
            .device_sets
            .get(&ds)
            .ok_or(EngineError::DeviceSetNotFound(ds))?;
        let handle = state
            .media
            .get(&ch)
            .ok_or(EngineError::ChannelNotFound(ch, ds))?;
        Ok(handle.sinks.pcm_tx.subscribe())
    }

    /// Silences a channel's audio while another channel carries the same call, so one copy of a
    /// repeated transmission is heard. Its blocks keep coming: only their samples go, and
    /// [`Engine::repeating_channels`] names it for as long as it lasts.
    pub fn hush_channel(&self, ds: u32, ch: u32, hushed: bool) -> Result<(), EngineError> {
        self.note_repeating(ds, ch, hushed);
        let inner = self.lock();
        let state = inner
            .device_sets
            .get(&ds)
            .ok_or(EngineError::DeviceSetNotFound(ds))?;
        let handle = state
            .media
            .get(&ch)
            .ok_or(EngineError::ChannelNotFound(ch, ds))?;
        handle
            .sinks
            .hushed
            .store(hushed, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    pub fn set_audio_fx(&self, node: &str, settings: AudioProcessing) -> Result<(), EngineError> {
        settings
            .validate()
            .map_err(|reason| EngineError::from(ChannelError::InvalidSettings(reason)))?;
        self.fx_hub().set(node, settings);
        Ok(())
    }

    pub fn retain_audio_fx(&self, nodes: &HashSet<String>) {
        self.fx_hub().retain(nodes);
    }

    pub fn subscribe_route_audio(
        &self,
        route: &AudioRoute,
    ) -> Result<broadcast::Receiver<AudioPacket>, EngineError> {
        match (&route.from, &route.fx) {
            (AudioFrom::Voice { node, .. }, None) => self.voices().subscribe_audio(node),
            (
                AudioFrom::Channel {
                    device_set,
                    channel,
                },
                None,
            ) => self.subscribe_audio(*device_set, *channel),
            (_, Some(_)) => {
                check_route(route)?;
                self.fx_hub()
                    .subscribe_audio(route, || self.fx_source(route))
            }
        }
    }

    pub fn subscribe_route_pcm(
        &self,
        route: &AudioRoute,
    ) -> Result<broadcast::Receiver<PcmBlock>, EngineError> {
        match (&route.from, &route.fx) {
            (AudioFrom::Voice { node, .. }, None) => self.voices().subscribe_pcm(node),
            (
                AudioFrom::Channel {
                    device_set,
                    channel,
                },
                None,
            ) => self.subscribe_pcm(*device_set, *channel),
            (_, Some(_)) => {
                check_route(route)?;
                self.fx_hub().subscribe_pcm(route, || self.fx_source(route))
            }
        }
    }

    /// Carries one mono 48 kHz frame of the voice `node` speaks to every wire that listens,
    /// through the node's Audio FX, and gives back what they hear, for the encoders.
    pub fn speak_voice<'a>(&self, node: &str, pcm: &'a [f32]) -> Cow<'a, [f32]> {
        let shaped = self.shaped(node, VoicePath::Wire, pcm);
        self.voices().speak(node, &shaped);
        shaped
    }

    /// One mono 48 kHz frame a voice chat lets on the air, through its node's Audio FX.
    pub fn shape_air<'a>(&self, node: &str, pcm: &'a [f32]) -> Cow<'a, [f32]> {
        self.shaped(node, VoicePath::Air, pcm)
    }

    /// Runs `node`'s chain for `path` over `pcm`, outside the hub's lock.
    fn shaped<'a>(&self, node: &str, path: VoicePath, pcm: &'a [f32]) -> Cow<'a, [f32]> {
        let held = self.voices().take_fx(node, path);
        let Some(mut fx) = held.or_else(|| self.fx_hub().stage(node).map(VoiceFx::new)) else {
            return Cow::Borrowed(pcm);
        };
        let mut processed = pcm.to_vec();
        if fx.run(&mut processed) {
            self.voices().restore_fx(node, path, fx);
        }
        Cow::Owned(processed)
    }

    /// Closes every voice but those of `nodes`, finishing their takes.
    pub fn retain_voices(&self, nodes: &HashSet<String>) {
        let ended = self.voices().retain(nodes);
        if ended.is_empty() {
            return;
        }
        for take in ended {
            let status = take.finish();
            self.ended(
                Taken::Audio {
                    recorder: status.node,
                },
                status.error,
            );
        }
        self.voice_changed();
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::Recordings,
        });
    }

    pub(crate) fn voices(&self) -> std::sync::MutexGuard<'_, crate::voices::VoiceHub> {
        self.voices
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn fx_hub(&self) -> std::sync::MutexGuard<'_, AudioFxHub> {
        self.audio_fx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn fx_source(&self, route: &AudioRoute) -> Result<FxSource, EngineError> {
        let Some((ds, ch)) = route.channel_addr() else {
            return Err(EngineError::Audio(
                "a voice runs its audio FX where it is spoken".to_owned(),
            ));
        };
        let inner = self.lock();
        let state = inner
            .device_sets
            .get(&ds)
            .ok_or(EngineError::DeviceSetNotFound(ds))?;
        let info = state
            .channels
            .iter()
            .find(|c| c.id == ch)
            .ok_or(EngineError::ChannelNotFound(ch, ds))?;
        if !descriptor_for(&info.settings.params)?.has_audio {
            return Err(EngineError::Audio(format!(
                "`{}` channels produce no audio for audio FX",
                info.settings.params.type_id()
            )));
        }
        let handle = state
            .media
            .get(&ch)
            .ok_or(EngineError::ChannelNotFound(ch, ds))?;
        Ok(FxSource {
            pcm: handle.sinks.pcm_tx.subscribe(),
            channels: sdrmm_decoder::audio_channels(&info.settings.params),
            profile: sdrmm_decoder::click_profile(&info.settings.params),
            capacity: crate::audio::pcm_channel_cap(sample_rate_of(&state.settings)),
        })
    }

    pub fn subscribe_video(
        &self,
        ds: u32,
        ch: u32,
    ) -> Result<broadcast::Receiver<VideoPacket>, EngineError> {
        let inner = self.lock();
        let state = inner
            .device_sets
            .get(&ds)
            .ok_or(EngineError::DeviceSetNotFound(ds))?;
        let info = state
            .channels
            .iter()
            .find(|c| c.id == ch)
            .ok_or(EngineError::ChannelNotFound(ch, ds))?;
        let descriptor = descriptor_for(&info.settings.params)?;
        if !descriptor.has_video {
            return Err(ChannelError::InvalidSettings(format!(
                "{} produces no video",
                descriptor.name
            ))
            .into());
        }
        let handle = state
            .media
            .get(&ch)
            .ok_or(EngineError::ChannelNotFound(ch, ds))?;
        Ok(handle.sinks.video_tx.subscribe())
    }

    #[must_use]
    pub fn channel_levels(&self, ds: u32) -> Vec<ChannelLevel> {
        let inner = self.lock();
        let Some(state) = inner.device_sets.get(&ds) else {
            return Vec::new();
        };
        state
            .channels
            .iter()
            .filter_map(|channel| {
                let media = state.media.get(&channel.id)?;
                Some(ChannelLevel {
                    channel: channel.id,
                    level_db: f32::from_bits(media.sinks.level_db.load(Ordering::Relaxed)),
                    peak_db: f32::from_bits(media.sinks.peak_db.load(Ordering::Relaxed)),
                    squelch_db: Some(f32::from_bits(
                        media.sinks.squelch_db.load(Ordering::Relaxed),
                    ))
                    .filter(|db| db.is_finite()),
                    shift_hz: Some(f64::from_bits(media.sinks.shift_hz.load(Ordering::Relaxed)))
                        .filter(|hz| *hz != 0.0 && hz.is_finite()),
                    open: media.sinks.audio_open.swap(false, Ordering::Relaxed),
                })
            })
            .collect()
    }

    #[must_use]
    pub fn lane_levels(&self, ds: u32) -> Vec<LaneLevel> {
        let inner = self.lock();
        let Some(state) = inner.device_sets.get(&ds) else {
            return Vec::new();
        };
        state
            .clip_meters
            .iter()
            .enumerate()
            .map(|(stream, meter)| LaneLevel {
                stream: stream as u32,
                peak_db: meter.take_peak_db(),
            })
            .collect()
    }

    #[must_use]
    pub fn device_sets_running(&self) -> Vec<u32> {
        let inner = self.lock();
        inner
            .device_sets
            .iter()
            .filter(|(_, state)| state.status == DeviceSetStatus::Running)
            .map(|(id, _)| *id)
            .collect()
    }

    #[must_use]
    pub fn device_sets_with_channels(&self) -> Vec<u32> {
        let inner = self.lock();
        inner
            .device_sets
            .iter()
            .filter(|(_, state)| !state.channels.is_empty())
            .map(|(id, _)| *id)
            .collect()
    }

    pub fn subscribe_iq(
        &self,
        ds: u32,
        ch: u32,
    ) -> Result<broadcast::Receiver<IqBlock>, EngineError> {
        let inner = self.lock();
        let state = inner
            .device_sets
            .get(&ds)
            .ok_or(EngineError::DeviceSetNotFound(ds))?;
        let handle = state
            .media
            .get(&ch)
            .ok_or(EngineError::ChannelNotFound(ch, ds))?;
        Ok(handle.sinks.iq_tx.subscribe())
    }

    pub fn subscribe_symbols(
        &self,
        ds: u32,
        ch: u32,
    ) -> Result<broadcast::Receiver<SymbolBlock>, EngineError> {
        let inner = self.lock();
        let state = inner
            .device_sets
            .get(&ds)
            .ok_or(EngineError::DeviceSetNotFound(ds))?;
        let handle = state
            .media
            .get(&ch)
            .ok_or(EngineError::ChannelNotFound(ch, ds))?;
        Ok(handle.sinks.symbol_tx.subscribe())
    }

    #[must_use]
    pub fn channel_types(&self) -> Vec<ChannelDescriptor> {
        crate::channel_types()
    }

    #[must_use]
    pub fn encoder_types(&self) -> Vec<sdrmm_wire::EncoderDescriptor> {
        sdrmm_decoder::encoder::encoders()
    }

    pub fn start_scan(
        self: &Arc<Self>,
        ds: u32,
        settings: ScanSettings,
    ) -> Result<ScannerStatus, EngineError> {
        scanner::session::start(self, ds, settings)
    }

    pub fn stop_scan(&self, ds: u32, channel: u32) -> Result<ScannerStatus, EngineError> {
        scanner::session::stop(self, ds, channel)
    }

    pub fn skip_scan(&self, ds: u32, channel: u32) -> Result<ScannerStatus, EngineError> {
        scanner::session::skip(self, ds, channel)
    }

    pub fn jump_scan(&self, ds: u32, channel: u32, hz: f64) -> Result<ScannerStatus, EngineError> {
        scanner::session::jump(self, ds, channel, hz)
    }

    pub fn start_hunt(
        self: &Arc<Self>,
        ds: u32,
        settings: HuntSettings,
    ) -> Result<HuntStatus, EngineError> {
        hunt::start(self, ds, settings)
    }

    pub fn stop_hunt(&self, ds: u32, channel: u32) -> Result<HuntStatus, EngineError> {
        hunt::stop(self, ds, channel)
    }

    pub fn control_playback(
        &self,
        ds: u32,
        request: &PlaybackRequest,
    ) -> Result<PlaybackStatus, EngineError> {
        let status = {
            let mut inner = self.lock();
            let state = inner
                .device_sets
                .get_mut(&ds)
                .ok_or(EngineError::DeviceSetNotFound(ds))?;
            let playback = state.playback.as_deref().ok_or_else(|| {
                EngineError::Device(DeviceError::Unsupported(
                    "this device is a radio, not a recording: there is nothing to seek in a \
                     signal that is still arriving"
                        .to_string(),
                ))
            })?;
            playback.control(request);
            let status = playback.status();
            inner.revision += 1;
            status
        };
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::DeviceSet(ds),
        });
        Ok(status)
    }

    #[must_use]
    pub fn sweeps_in_firmware(&self, ds: u32) -> bool {
        self.lock()
            .device_sets
            .get(&ds)
            .is_some_and(|state| state.capabilities.hardware_sweep)
    }

    pub(crate) fn scan_lane(&self, ds: u32) -> Option<scanner::ScanLane> {
        let (runtime, rate, clean_fraction) = {
            let inner = self.lock();
            let state = inner.device_sets.get(&ds)?;
            if state.status != DeviceSetStatus::Running {
                return None;
            }
            (
                state.runtime.clone(),
                sample_rate_of(&state.settings),
                state.capabilities.clean_fraction,
            )
        };
        let in_flight = lock_runtime(&runtime).in_flight_samples();
        Some(scanner::ScanLane::new(rate, clean_fraction, in_flight))
    }

    pub(crate) fn claim_scan_pace(
        &self,
        ds: u32,
        stream: u32,
    ) -> Result<ScanPaceClaim, EngineError> {
        let (runtime, streams) = {
            let inner = self.lock();
            let state = inner
                .device_sets
                .get(&ds)
                .ok_or(EngineError::DeviceSetNotFound(ds))?;
            (state.runtime.clone(), state.physical_streams())
        };
        lock_runtime(&runtime)
            .claim_scan_pace(stream)
            .ok_or(EngineError::StreamOutOfRange { stream, streams })
    }

    pub(crate) fn scan_reaches(&self, ds: u32, ch: u32, hz: f64) -> Result<bool, EngineError> {
        let inner = self.lock();
        let state = inner
            .device_sets
            .get(&ds)
            .ok_or(EngineError::DeviceSetNotFound(ds))?;
        let channel = state
            .channels
            .iter()
            .find(|c| c.id == ch)
            .ok_or(EngineError::ChannelNotFound(ch, ds))?;
        let moved = ChannelInfo {
            settings: sdrmm_wire::ChannelSettings {
                frequency_hz: hz,
                ..channel.settings.clone()
            },
            ..channel.clone()
        };
        if state.hears(channel.stream, &moved.settings) {
            return Ok(true);
        }
        let scope = state.capabilities.per_stream;
        if !state.tunes_freely()
            || !state
                .settings
                .for_stream(channel.stream, &scope)
                .tunes_itself()
        {
            return Ok(false);
        }
        let mut channels: Vec<ChannelInfo> = state
            .channels
            .iter()
            .map(|c| if c.id == ch { moved.clone() } else { c.clone() })
            .collect();
        channels.extend(state.scan_edges());
        let mut settled = state.settings.clone();
        if let Some(delta) = plan_center(
            &state.capabilities,
            &settled,
            &channels,
            state.sent_span(ds),
        ) {
            settled.merge_from(&delta);
        }
        Ok(state.hears_with(&settled, channel.stream, &moved.settings))
    }

    pub(crate) fn decoder_of(&self, ds: u32, ch: u32) -> Option<hunt::Decoder> {
        let inner = self.lock();
        inner
            .device_sets
            .get(&ds)?
            .channels
            .iter()
            .find(|channel| channel.id == ch)
            .map(hunt::Decoder::of)
    }

    pub(crate) fn scan_tune_channel(
        &self,
        ds: u32,
        ch: u32,
        frequency_hz: f64,
    ) -> Result<bool, EngineError> {
        let (tuned, device_rate) = {
            let inner = self.lock();
            let state = inner
                .device_sets
                .get(&ds)
                .ok_or(EngineError::DeviceSetNotFound(ds))?;
            let info = state
                .channels
                .iter()
                .find(|c| c.id == ch)
                .ok_or(EngineError::ChannelNotFound(ch, ds))?;
            if info.settings.frequency_hz == frequency_hz {
                return Ok(false);
            }
            let mut settings = info.settings.clone();
            settings.frequency_hz = frequency_hz;
            (settings, state.lane_rate(info.stream))
        };
        let fresh = ChannelHost::retuned_decoder(&tuned, device_rate).unwrap_or_else(|error| {
            tracing::warn!(ds, channel = ch, %error, "a retuned decoder failed to build");
            None
        });
        {
            let mut inner = self.lock();
            let state = inner
                .device_sets
                .get_mut(&ds)
                .ok_or(EngineError::DeviceSetNotFound(ds))?;
            let info = state
                .channels
                .iter_mut()
                .find(|c| c.id == ch)
                .ok_or(EngineError::ChannelNotFound(ch, ds))?;
            if info.settings.frequency_hz == frequency_hz {
                return Ok(false);
            }
            info.settings.frequency_hz = frequency_hz;
            let stream = info.stream;
            let unchanged = info.settings == tuned;
            let fresh = fresh.filter(|_| unchanged && state.lane_rate(stream) == device_rate);
            if !state.runtime.sweeping() {
                state.send_dsp(
                    stream,
                    DspCommand::RetuneChannel {
                        id: ch,
                        frequency_hz,
                        fresh,
                    },
                );
            }
            inner.revision += 1;
            inner.transmitters_follow(ds);
        }
        let moved = self.settle_tuning(ds);
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::DeviceSet(ds),
        });
        Ok(moved)
    }

    pub fn subscribe_spectrum(
        &self,
        ds: u32,
        stream: u32,
    ) -> Result<broadcast::Receiver<SpectrumSnapshot>, EngineError> {
        let (runtime, streams) = {
            let inner = self.lock();
            let state = inner
                .device_sets
                .get(&ds)
                .ok_or(EngineError::DeviceSetNotFound(ds))?;
            (state.runtime.clone(), state.physical_streams())
        };
        lock_runtime(&runtime)
            .subscribe(stream)
            .ok_or(EngineError::StreamOutOfRange { stream, streams })
    }

    /// Reads the spectrum for statistics only: it keeps every sample analysed once, but not
    /// the display's overlapped transforms.
    pub fn subscribe_spectrum_background(
        &self,
        ds: u32,
        stream: u32,
    ) -> Result<BackgroundSpectrum, EngineError> {
        let (runtime, streams) = {
            let inner = self.lock();
            let state = inner
                .device_sets
                .get(&ds)
                .ok_or(EngineError::DeviceSetNotFound(ds))?;
            (state.runtime.clone(), state.physical_streams())
        };
        lock_runtime(&runtime)
            .subscribe_background(stream)
            .ok_or(EngineError::StreamOutOfRange { stream, streams })
    }

    /// Asks a lane to overlap its display transforms by `overlap` while the claim lives.
    pub fn claim_spectrum_overlap(
        &self,
        ds: u32,
        stream: u32,
        overlap: SpectrumOverlap,
    ) -> Result<OverlapClaim, EngineError> {
        let (runtime, streams) = {
            let inner = self.lock();
            let state = inner
                .device_sets
                .get(&ds)
                .ok_or(EngineError::DeviceSetNotFound(ds))?;
            (state.runtime.clone(), state.physical_streams())
        };
        lock_runtime(&runtime)
            .claim_overlap(stream, overlap)
            .ok_or(EngineError::StreamOutOfRange { stream, streams })
    }
}

fn check_route(route: &AudioRoute) -> Result<(), EngineError> {
    route
        .validate()
        .map_err(|reason| EngineError::from(ChannelError::InvalidSettings(reason)))
}
