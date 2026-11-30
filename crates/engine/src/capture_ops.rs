use std::path::PathBuf;

use sdrmm_wire::{
    AudioFrom, AudioRecordingStatus, AudioRoute, DeviceSetStatus, NetworkExportSettings,
    NetworkExportStatus, ServerEvent, StateScope,
};

use crate::{
    AudioTake, ChannelAudioRecording, DEFAULT_CENTER_HZ, Engine, EngineError, FinalizedRecording,
    NetworkExportState, RecordingState,
    armed::{Refused, until_committed},
    audio_fx::FxController,
    audio_recording::{self, AudioRecorderTap, AudioRecordingShared, WavTake},
    check_export_request, network_export,
    planning::descriptor_for,
    publishing::recording::RecordingPublisher,
    reattach::SWEEPING,
    recording::{self, ArmedTake, IqTake, RecorderTap, RecordingShared},
    runtime::DspCommand,
    sample_rate_of,
};

/// An IQ take armed for a radio, with the rate it was armed at.
pub(crate) struct IqArm {
    pub(crate) take: ArmedTake<RecorderTap, RecordingShared>,
    publisher: RecordingPublisher,
    stream: u32,
    rate: f64,
}

/// A channel's audio take armed, with the channel as it was then.
pub(crate) struct AudioArm {
    pub(crate) take: ArmedTake<AudioRecorderTap, AudioRecordingShared>,
    source: AudioSource,
    fx_control: Option<FxController>,
}

impl Engine {
    pub fn start_recording(
        &self,
        ds: u32,
        stream: u32,
        node: Option<&str>,
    ) -> Result<(), EngineError> {
        until_committed(
            || self.arm_recording(ds, stream),
            |armed| self.commit_recording(ds, node, armed),
        )?;
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::DeviceSet(ds),
        });
        Ok(())
    }

    pub(crate) fn arm_recording(&self, ds: u32, stream: u32) -> Result<IqArm, EngineError> {
        let (rate, center, hardware) = {
            let inner = self.lock();
            let state = inner
                .device_sets
                .get(&ds)
                .ok_or(EngineError::DeviceSetNotFound(ds))?;
            state.check_physical(stream)?;
            if state.recording.is_some() {
                return Err(EngineError::Recording("already recording".to_string()));
            }
            if state.runtime.sweeping() {
                return Err(EngineError::Recording(SWEEPING.to_owned()));
            }
            if state.status != DeviceSetStatus::Running {
                return Err(EngineError::Recording(
                    "device set is not running".to_string(),
                ));
            }
            let center = state
                .settings
                .for_stream(stream, &state.capabilities.per_stream)
                .center_hz
                .unwrap_or(DEFAULT_CENTER_HZ);
            (
                sample_rate_of(&state.settings),
                center,
                state.info.label.clone(),
            )
        };
        let take = recording::arm(
            self.recordings_dir.as_deref(),
            &IqTake {
                prefix: format!("rec_{ds}"),
                stream,
                sample_rate: rate,
                center_hz: center,
                hardware: &hardware,
                arrival_rate: rate,
            },
        )?;
        let publisher = RecordingPublisher::new(rate).map_err(|error| {
            EngineError::RecordingIo(format!("start recording publisher: {error}"))
        })?;
        Ok(IqArm {
            take,
            publisher,
            stream,
            rate,
        })
    }

    pub(crate) fn commit_recording(
        &self,
        ds: u32,
        node: Option<&str>,
        armed: IqArm,
    ) -> Result<(), Refused> {
        let mut inner = self.lock();
        let state = inner.device_sets.get_mut(&ds).ok_or(Refused::Moved)?;
        if state.rate_patches > 0 {
            return Err(EngineError::Recording(
                "a sample-rate change is in flight; retry once it completes".to_string(),
            )
            .into());
        }
        let fits = state.status == DeviceSetStatus::Running
            && state.recording.is_none()
            && state.check_physical(armed.stream).is_ok()
            && sample_rate_of(&state.settings) == armed.rate;
        if !fits {
            return Err(Refused::Moved);
        }
        let IqArm {
            take,
            publisher,
            stream,
            ..
        } = armed;
        let (tap, take) = take.commit();
        state.recording = Some(RecordingState {
            take,
            stream,
            node: node.map(str::to_owned),
            position: Some(tap.position()),
            overruns_at_start: state.overruns_total(),
            samples_seen: 0,
            error_seen: false,
        });
        state.send_dsp(stream, DspCommand::StartRecording { tap, publisher });
        inner.revision += 1;
        Ok(())
    }

    pub fn stop_recording(&self, ds: u32) -> Result<FinalizedRecording, EngineError> {
        let (recording, overruns) = {
            let mut inner = self.lock();
            let state = inner
                .device_sets
                .get_mut(&ds)
                .ok_or(EngineError::DeviceSetNotFound(ds))?;
            let Some(recording) = state.recording.take() else {
                return Err(EngineError::Recording("not recording".to_string()));
            };
            state.send_dsp(recording.stream, DspCommand::StopRecording);
            let overruns = state.overrun_meter();
            inner.revision += 1;
            (recording, overruns)
        };
        let RecordingState {
            mut take,
            stream,
            mut position,
            overruns_at_start,
            ..
        } = recording;
        drop(position.take());
        take.finish();
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::DeviceSet(ds),
        });
        let overruns_now = overruns.total();
        Ok(FinalizedRecording {
            samples: take.shared.samples(),
            bytes: take.shared.bytes(),
            error: take.shared.error(),
            stem: take.path,
            stream,
            started_at: take.started_at,
            overruns: overruns_now.saturating_sub(overruns_at_start),
        })
    }

    #[must_use]
    pub fn audio_recordings_dir(&self) -> Option<PathBuf> {
        self.recordings_dir
            .as_deref()
            .map(audio_recording::audio_dir)
    }

    pub fn start_audio_recording(
        &self,
        node: &str,
        route: &AudioRoute,
        skip_silence: bool,
    ) -> Result<AudioRecordingStatus, EngineError> {
        if route.fx.is_some() {
            route.validate().map_err(EngineError::Recording)?;
        }
        let addr = match &route.from {
            AudioFrom::Channel {
                device_set,
                channel,
            } => (*device_set, *channel),
            AudioFrom::Voice { node: voice, .. } => {
                return self.start_voice_recording(node, voice, skip_silence);
            }
        };
        let take = AudioTake {
            node: node.to_owned(),
            channel: addr.1,
        };
        let status = until_committed(
            || self.arm_audio(&take, addr, route, skip_silence),
            |armed| self.commit_audio(&take, addr.0, route, armed),
        )?;
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::DeviceSet(addr.0),
        });
        Ok(status)
    }

    pub(crate) fn arm_audio(
        &self,
        take: &AudioTake,
        addr: (u32, u32),
        route: &AudioRoute,
        skip_silence: bool,
    ) -> Result<AudioArm, EngineError> {
        let source = self.audio_source(take, addr)?;
        let started_at = jiff::Timestamp::now();
        let armed = audio_recording::arm(
            self.recordings_dir.as_deref(),
            &WavTake {
                stem: sdrmm_recorder::audio_stem(started_at, &source.mode, source.freq_hz),
                started_at,
                channels: source.channels,
                arrival_rate: source.device_rate,
                skip_silence,
            },
        )?;
        let fx_control = route
            .fx
            .as_ref()
            .map(|_| self.fx_hub().control(route, || self.fx_source(route)))
            .transpose()?;
        Ok(AudioArm {
            take: armed,
            source,
            fx_control,
        })
    }

    fn audio_source(
        &self,
        take: &AudioTake,
        (ds, ch): (u32, u32),
    ) -> Result<AudioSource, EngineError> {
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
        if state.audio_recordings.contains_key(take) {
            return Err(EngineError::Recording(
                "this recorder already records this channel".to_string(),
            ));
        }
        if state.status != DeviceSetStatus::Running {
            return Err(EngineError::Recording(
                "device set is not running".to_string(),
            ));
        }
        if !descriptor_for(&channel.settings.params)?.has_audio {
            return Err(EngineError::Recording(format!(
                "`{}` channels produce no audio to record",
                channel.settings.params.type_id()
            )));
        }
        Ok(AudioSource {
            stream: channel.stream,
            channels: sdrmm_decoder::audio_channels(&channel.settings.params),
            device_rate: sample_rate_of(&state.settings),
            mode: channel.settings.params.type_id().to_owned(),
            freq_hz: channel.settings.frequency_hz,
        })
    }

    pub(crate) fn commit_audio(
        &self,
        take: &AudioTake,
        ds: u32,
        route: &AudioRoute,
        armed: AudioArm,
    ) -> Result<AudioRecordingStatus, Refused> {
        let refused = {
            let mut inner = self.lock();
            let state = inner.device_sets.get_mut(&ds).ok_or(Refused::Moved)?;
            let fits = state.status == DeviceSetStatus::Running
                && !state.audio_recordings.contains_key(take)
                && state.channels.iter().any(|c| {
                    c.id == take.channel
                        && c.stream == armed.source.stream
                        && sdrmm_decoder::audio_channels(&c.settings.params)
                            == armed.source.channels
                });
            if !fits {
                return Err(Refused::Moved);
            }
            let AudioArm {
                take: armed,
                source,
                fx_control,
            } = armed;
            let mut taps = state.route_taps(take.channel, route.fx.as_deref());
            let delivered = armed.feed(|tap| {
                taps.push(tap.clone());
                let taps = audio_recording::AudioTaps::of(taps);
                state
                    .send_taps(route, source.stream, fx_control.as_ref(), taps)
                    .then_some(tap)
            });
            match delivered {
                Ok((tap, recorded)) => {
                    let recording = ChannelAudioRecording {
                        node: take.node.clone(),
                        route: route.clone(),
                        stream: source.stream,
                        channels: source.channels,
                        tap,
                        take: recorded,
                        fx_control,
                        frames_seen: 0,
                        error_seen: false,
                    };
                    let status = recording.status();
                    state.audio_recordings.insert(take.clone(), recording);
                    inner.revision += 1;
                    return Ok(status);
                }
                Err(rest) => rest,
            }
        };
        drop(refused);
        Err(Refused::Moved)
    }

    pub fn set_audio_skip_silence(
        &self,
        node: &str,
        ds: u32,
        ch: u32,
        skip: bool,
    ) -> Result<(), EngineError> {
        let inner = self.lock();
        let recording = inner
            .device_sets
            .get(&ds)
            .ok_or(EngineError::DeviceSetNotFound(ds))?
            .audio_recordings
            .get(&AudioTake {
                node: node.to_owned(),
                channel: ch,
            })
            .ok_or_else(not_recording)?;
        recording.take.shared.set_skip_silence(skip);
        Ok(())
    }

    pub fn stop_audio_recording(
        &self,
        node: &str,
        ds: u32,
        ch: u32,
    ) -> Result<AudioRecordingStatus, EngineError> {
        let take = AudioTake {
            node: node.to_owned(),
            channel: ch,
        };
        let recording = {
            let mut inner = self.lock();
            let state = inner
                .device_sets
                .get_mut(&ds)
                .ok_or(EngineError::DeviceSetNotFound(ds))?;
            let recording = state
                .audio_recordings
                .remove(&take)
                .ok_or_else(not_recording)?;
            let taps = state.route_taps(ch, recording.route.fx.as_deref());
            state.send_taps(
                &recording.route,
                recording.stream,
                recording.fx_control.as_ref(),
                audio_recording::AudioTaps::of(taps),
            );
            inner.revision += 1;
            recording
        };
        let status = recording.finish();
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::DeviceSet(ds),
        });
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::Recordings,
        });
        Ok(status)
    }

    pub fn start_network_export(
        &self,
        ds: u32,
        node: &str,
        stream: u32,
        settings: &NetworkExportSettings,
    ) -> Result<NetworkExportStatus, EngineError> {
        check_export_request(node, settings)?;
        loop {
            let rate = {
                let inner = self.lock();
                let state = inner
                    .device_sets
                    .get(&ds)
                    .ok_or(EngineError::DeviceSetNotFound(ds))?;
                state.check_physical(stream)?;
                if state.network_export.is_some() {
                    return Err(EngineError::NetworkExport(
                        "another network export is already active".to_owned(),
                    ));
                }
                if state.runtime.sweeping() {
                    return Err(EngineError::NetworkExport(SWEEPING.to_owned()));
                }
                if state.status != DeviceSetStatus::Running {
                    return Err(EngineError::NetworkExport(
                        "device set is not running".to_owned(),
                    ));
                }
                sample_rate_of(&state.settings)
            };
            let network_export::Started {
                armed,
                refeed,
                shared,
            } = network_export::start(settings)?;
            let verdict = {
                let mut inner = self.lock();
                match inner.device_sets.get_mut(&ds) {
                    Some(state)
                        if state.status == DeviceSetStatus::Running
                            && state.network_export.is_none()
                            && state.rate_patches == 0
                            && state.check_physical(stream).is_ok()
                            && sample_rate_of(&state.settings) == rate =>
                    {
                        let center = state
                            .settings
                            .for_stream(stream, &state.capabilities.per_stream)
                            .center_hz
                            .unwrap_or(DEFAULT_CENTER_HZ);
                        let (tap, writer) = armed.commit();
                        let export = NetworkExportState {
                            clients_seen: 0,
                            node: node.to_owned(),
                            stream,
                            settings: settings.clone(),
                            sample_rate: rate.round() as u64,
                            center_hz: center.round() as i64,
                            shared,
                            refeed: Some(refeed),
                            writer,
                            overruns_at_start: state.overruns_total(),
                            samples_seen: 0,
                            error_seen: false,
                        };
                        let status = export.status(state.overruns_total());
                        state.network_export = Some(export);
                        state.send_dsp(stream, DspCommand::StartNetworkExport { tap });
                        inner.revision += 1;
                        Ok(status)
                    }
                    Some(state) => Err(state.rate_patches > 0),
                    None => Err(false),
                }
            };
            match verdict {
                Ok(status) => {
                    self.emit(ServerEvent::StateChanged {
                        scope: StateScope::DeviceSet(ds),
                    });
                    return Ok(status);
                }
                Err(true) => {
                    return Err(EngineError::NetworkExport(
                        "a sample-rate change is in flight; retry once it completes".to_owned(),
                    ));
                }
                Err(false) => {}
            }
        }
    }

    pub fn stop_network_export(
        &self,
        ds: u32,
        node: &str,
    ) -> Result<NetworkExportStatus, EngineError> {
        let (export, overruns) = {
            let mut inner = self.lock();
            let state = inner
                .device_sets
                .get_mut(&ds)
                .ok_or(EngineError::DeviceSetNotFound(ds))?;
            let Some(active) = state.network_export.as_ref() else {
                return Err(EngineError::NetworkExport(
                    "network export is not active".to_owned(),
                ));
            };
            if active.node != node {
                return Err(EngineError::NetworkExport(format!(
                    "network export belongs to node `{}`",
                    active.node
                )));
            }
            let Some(export) = state.network_export.take() else {
                return Err(EngineError::NetworkExport(
                    "network export vanished while stopping".to_owned(),
                ));
            };
            state.send_dsp(export.stream, DspCommand::StopNetworkExport);
            let overruns = state.overrun_meter();
            inner.revision += 1;
            (export, overruns)
        };
        let overruns_now = overruns.total();
        let mut export = export;
        export.join();
        let status = export.status(overruns_now);
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::DeviceSet(ds),
        });
        Ok(status)
    }
}

struct AudioSource {
    stream: u32,
    channels: u8,
    device_rate: f64,
    mode: String,
    freq_hz: f64,
}

fn not_recording() -> EngineError {
    EngineError::Recording("this audio is not recording".to_string())
}
