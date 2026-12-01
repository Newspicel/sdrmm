use std::sync::MutexGuard;

use sdrmm_device::DeviceError;
use sdrmm_wire::{ChannelInfo, ChannelSettings, DeviceSettings, ServerEvent, StateScope};

use crate::{
    ChannelAudioRecording, ChannelMedia, Engine, EngineError, Inner, RebuildEntry, nodes_of,
    planning::{descriptor_for, tuner_reaches, validate_channel, validate_streams},
    runtime::{ChannelHost, DspCommand},
    sinks::BasebandSinks,
};

/// A host built for a channel as it stands, with the engine still locked so it goes in before
/// anything moves again.
pub(crate) struct Settled<'a> {
    pub(crate) inner: MutexGuard<'a, Inner>,
    pub(crate) built: Result<Box<ChannelHost>, EngineError>,
    pub(crate) settings: ChannelSettings,
}

impl Engine {
    /// Builds a host for the channel `rebuild` names, again whenever its lane or settings moved
    /// during the build; `None` once the channel or its device set is gone.
    pub(crate) fn settle_host(&self, ds: u32, rebuild: RebuildEntry) -> Option<Settled<'_>> {
        let RebuildEntry {
            id,
            stream,
            mut settings,
            sinks,
        } = rebuild;
        let (mut built_rate, mut built_center, node) = {
            let inner = self.lock();
            let state = inner.device_sets.get(&ds)?;
            let node = state
                .channels
                .iter()
                .find(|c| c.id == id)
                .and_then(|c| c.node.clone());
            (state.lane_rate(stream), state.lane_center(stream), node)
        };
        loop {
            let built = descriptor_for(&settings.params)
                .and_then(|d| validate_channel(&d, &settings))
                .and_then(|()| {
                    ChannelHost::build(
                        built_rate,
                        built_center,
                        &settings,
                        sinks.clone(),
                        self.decoded_sink(ds, id, node.as_deref()),
                    )
                    .map_err(EngineError::from)
                });
            let inner = self.lock();
            let state = inner.device_sets.get(&ds)?;
            let current_rate = state.lane_rate(stream);
            let current_center = state.lane_center(stream);
            let info = state.channels.iter().find(|c| c.id == id)?;
            if current_rate == built_rate
                && current_center == built_center
                && info.settings == settings
            {
                return Some(Settled {
                    inner,
                    built,
                    settings,
                });
            }
            settings = info.settings.clone();
            built_rate = current_rate;
            built_center = current_center;
        }
    }

    /// Builds a channel's host again and hands it the channel's recordings and export; `feed` is
    /// the transmit feed held for it while its runtime was replaced.
    pub(crate) fn rebuild_channel(
        &self,
        ds: u32,
        rebuild: RebuildEntry,
        dead: &mut Vec<ChannelMedia>,
        feed: Option<crate::transmit::TxFeedTap>,
    ) {
        let (id, stream) = (rebuild.id, rebuild.stream);
        let Some(Settled {
            mut inner, built, ..
        }) = self.settle_host(ds, rebuild)
        else {
            return;
        };
        let Some(state) = inner.device_sets.get_mut(&ds) else {
            return;
        };
        match built {
            Ok(mut host) => {
                if let Some(media) = state.media.get(&id) {
                    host.position_changed(media.position.as_ref());
                }
                if let Some(feed) = feed {
                    host.feed_transmitter(feed);
                }
                state.send_dsp(
                    stream,
                    DspCommand::AddChannel {
                        id,
                        host,
                        reset_state: false,
                    },
                );
                state.rearm_audio_recording(id, stream);
                state.rearm_baseband_sinks(id, stream);
                inner.revision += 1;
            }
            Err(e) => {
                tracing::error!(ds, channel = id, error = %e, "channel rebuild failed after rate change; removing channel");
                self.forget_faces(nodes_of(state.channels.iter().filter(|c| c.id == id)));
                state.channels.retain(|c| c.id != id);
                dead.extend(state.media.remove(&id));
                let recordings = state.take_audio_recordings(id);
                let orphaned = state.release_baseband_sinks(id, stream);
                state.send_dsp(stream, DspCommand::RemoveChannel { id });
                inner.revision += 1;
                drop(inner);
                for recording in recordings {
                    self.end_audio(recording);
                }
                self.close_baseband_sinks(ds, id, orphaned, "the channel was removed");
            }
        }
    }

    pub fn validate_configuration(
        &self,
        ds: u32,
        settings: &DeviceSettings,
        channels: &[ChannelSettings],
    ) -> Result<(), EngineError> {
        let inner = self.lock();
        let state = inner
            .device_sets
            .get(&ds)
            .ok_or(EngineError::DeviceSetNotFound(ds))?;
        let caps = &state.capabilities;
        if let Some(center) = settings.center_hz
            && !tuner_reaches(caps, center)
        {
            return Err(DeviceError::Unsupported(format!(
                "{center} Hz is outside this device's tuning range"
            ))
            .into());
        }
        validate_streams(caps, settings)?;
        for channel in channels {
            let descriptor = descriptor_for(&channel.params)?;
            validate_channel(&descriptor, channel)?;
        }
        Ok(())
    }

    pub fn add_channel(
        &self,
        ds: u32,
        stream: u32,
        settings: ChannelSettings,
    ) -> Result<u32, EngineError> {
        self.add_channel_for(ds, stream, settings, None)
    }

    pub fn add_channel_for(
        &self,
        ds: u32,
        stream: u32,
        settings: ChannelSettings,
        node: Option<&str>,
    ) -> Result<u32, EngineError> {
        let descriptor = descriptor_for(&settings.params)?;
        let settings = descriptor.shaped(None, settings)?;
        let (mut device_rate, mut center_hz, id) = {
            let mut inner = self.lock();
            let state = inner
                .device_sets
                .get_mut(&ds)
                .ok_or(EngineError::DeviceSetNotFound(ds))?;
            state.check_stream(stream)?;
            state.check_room(stream)?;
            let id = state.next_channel_id;
            state.next_channel_id += 1;
            (state.lane_rate(stream), state.lane_center(stream), id)
        };
        let created =
            ChannelMedia::new(sdrmm_decoder::audio_channels(&settings.params), device_rate)?;
        let sinks = created.sinks.clone();
        let mut media = Some(created);

        let staged = loop {
            let built = validate_channel(&descriptor, &settings).and_then(|()| {
                ChannelHost::build(
                    device_rate,
                    center_hz,
                    &settings,
                    sinks.clone(),
                    self.decoded_sink(ds, id, node),
                )
                .map_err(EngineError::from)
            });
            let host = match built {
                Ok(host) => host,
                Err(e) => break Err(e),
            };
            let mut inner = self.lock();
            let Some(state) = inner.device_sets.get_mut(&ds) else {
                break Err(EngineError::DeviceSetNotFound(ds));
            };
            if let Err(e) = state
                .check_stream(stream)
                .and_then(|()| state.check_room(stream))
            {
                break Err(e);
            }
            let current_rate = state.lane_rate(stream);
            let current_center = state.lane_center(stream);
            if current_rate != device_rate || current_center != center_hz {
                device_rate = current_rate;
                center_hz = current_center;
                continue;
            }
            state.channels.push(ChannelInfo {
                band: None,
                id,
                stream,
                node: node.map(str::to_owned),
                settings,
                out_of_band: None,
                rejected: 0,
                skipped: 0,
                audio_recordings: Vec::new(),
                baseband_recording: None,
                network_export: None,
            });
            if let Some(handle) = media.take() {
                state.media.insert(id, handle);
            }
            state.send_dsp(
                stream,
                DspCommand::AddChannel {
                    id,
                    host,
                    reset_state: false,
                },
            );
            inner.revision += 1;
            break Ok(id);
        };
        let id = match staged {
            Ok(id) => id,
            Err(e) => {
                drop(sinks);
                if let Some(handle) = media.take() {
                    handle.shutdown();
                }
                return Err(e);
            }
        };
        self.settle_tuning(ds);
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::DeviceSet(ds),
        });
        Ok(id)
    }

    pub fn patch_channel(
        &self,
        ds: u32,
        ch: u32,
        settings: ChannelSettings,
    ) -> Result<(), EngineError> {
        let descriptor = descriptor_for(&settings.params)?;
        let (old, sinks, mut device_rate, mut center_hz, node) = {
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
            let handle = state
                .media
                .get(&ch)
                .ok_or(EngineError::ChannelNotFound(ch, ds))?;
            (
                info.settings.clone(),
                handle.sinks.clone(),
                state.lane_rate(info.stream),
                state.lane_center(info.stream),
                info.node.clone(),
            )
        };
        let settings = descriptor.shaped(Some(&old), settings)?;
        let mut need_host = old != settings;
        let mut orphaned: Vec<ChannelAudioRecording> = Vec::new();
        let mut orphaned_baseband = BasebandSinks::default();
        let staged = loop {
            if let Err(e) = validate_channel(&descriptor, &settings) {
                break Err(e);
            }
            let host = if need_host {
                match ChannelHost::build(
                    device_rate,
                    center_hz,
                    &settings,
                    sinks.clone(),
                    self.decoded_sink(ds, ch, node.as_deref()),
                ) {
                    Ok(host) => Some(host),
                    Err(e) => break Err(e.into()),
                }
            } else {
                None
            };
            let mut inner = self.lock();
            let Some(state) = inner.device_sets.get_mut(&ds) else {
                break Err(EngineError::DeviceSetNotFound(ds));
            };
            let stream = state
                .channels
                .iter()
                .find(|c| c.id == ch)
                .map_or(0, |c| c.stream);
            let current_rate = state.lane_rate(stream);
            let current_center = state.lane_center(stream);
            if current_rate != device_rate || current_center != center_hz {
                device_rate = current_rate;
                center_hz = current_center;
                continue;
            }
            let Some(info) = state.channels.iter_mut().find(|c| c.id == ch) else {
                break Err(EngineError::ChannelNotFound(ch, ds));
            };
            if info.settings != old && host.is_none() {
                need_host = true;
                continue;
            }
            let stream = info.stream;
            let prev = std::mem::replace(&mut info.settings, settings);
            let reset_state = prev.params.type_id() != info.settings.params.type_id();
            let rate_moved = sdrmm_decoder::input_rate(&prev.params)
                != sdrmm_decoder::input_rate(&info.settings.params);
            if let Some(mut host) = host {
                if let Some(media) = state.media.get(&ch) {
                    host.position_changed(media.position.as_ref());
                }
                if rate_moved {
                    orphaned_baseband = state.release_baseband_sinks(ch, stream);
                }
                state.send_dsp(
                    stream,
                    DspCommand::AddChannel {
                        id: ch,
                        host,
                        reset_state,
                    },
                );
                if reset_state && !rate_moved {
                    state.rearm_baseband_sinks(ch, stream);
                }
                if descriptor.has_audio {
                    state.rearm_audio_recording(ch, stream);
                } else {
                    orphaned = state.take_audio_recordings(ch);
                }
            }
            inner.revision += 1;
            inner.transmitters_follow(ds);
            break Ok(());
        };
        for recording in orphaned {
            tracing::info!(
                ds,
                channel = ch,
                "channel audio recording finished: the channel no longer produces audio"
            );
            self.end_audio(recording);
            self.emit(ServerEvent::StateChanged {
                scope: StateScope::Recordings,
            });
        }
        self.close_baseband_sinks(ds, ch, orphaned_baseband, "the channel was rebuilt");
        staged?;
        self.settle_tuning(ds);
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::DeviceSet(ds),
        });
        Ok(())
    }

    pub fn remove_channel(&self, ds: u32, ch: u32) -> Result<(), EngineError> {
        let (scanner, hunt) = {
            let mut inner = self.lock();
            let state = inner
                .device_sets
                .get_mut(&ds)
                .ok_or(EngineError::DeviceSetNotFound(ds))?;
            (state.scanners.remove(&ch), state.hunts.remove(&ch))
        };
        if let Some(scanner) = scanner {
            scanner.stop_and_join();
        }
        if let Some(hunt) = hunt {
            hunt.stop_and_join();
        }
        let (handle, recording, baseband) = {
            let mut inner = self.lock();
            let state = inner
                .device_sets
                .get_mut(&ds)
                .ok_or(EngineError::DeviceSetNotFound(ds))?;
            let (stream, node) = state
                .channels
                .iter()
                .find(|c| c.id == ch)
                .map(|c| (c.stream, c.node.clone()))
                .ok_or(EngineError::ChannelNotFound(ch, ds))?;
            self.forget_faces(node.as_deref());
            state.channels.retain(|c| c.id != ch);
            let handle = state.media.remove(&ch);
            let recordings = state.take_audio_recordings(ch);
            let baseband = state.release_baseband_sinks(ch, stream);
            state.send_dsp(stream, DspCommand::RemoveChannel { id: ch });
            inner.forfeit_feeds(ds, Some(ch));
            inner.revision += 1;
            (handle, recordings, baseband)
        };
        for recording in recording {
            self.end_audio(recording);
        }
        self.close_baseband_sinks(ds, ch, baseband, "the channel was removed");
        if let Some(handle) = handle {
            handle.shutdown();
        }
        self.settle_tuning(ds);
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::DeviceSet(ds),
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests;
