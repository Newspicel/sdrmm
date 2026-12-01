use sdrmm_wire::{
    DeviceSetStatus, NetworkExportSettings, NetworkExportStatus, RecordingStatus, ServerEvent,
    StateScope,
};

use crate::{
    DeviceSetState, Engine, EngineError, NetworkExportState,
    armed::{Refused, until_committed},
    check_export_request, descriptor_for,
    ended::Taken,
    network_export,
    recording::{self, ArmedTake, IqTake, RecorderTap, RecordingShared, Take},
    runtime::DspCommand,
};

pub(crate) struct ChannelBasebandRecording {
    pub(crate) stream: u32,
    pub(crate) tap: RecorderTap,
    pub(crate) take: Take<RecordingShared>,
    pub(crate) overruns_at_start: u64,
    pub(crate) samples_seen: u64,
    pub(crate) error_seen: bool,
}

/// A channel's baseband take armed, with the plan it was armed for.
pub(crate) struct BasebandArm {
    pub(crate) take: ArmedTake<RecorderTap, RecordingShared>,
    plan: BasebandPlan,
}

impl ChannelBasebandRecording {
    pub(crate) fn status(&self, overruns_now: u64) -> RecordingStatus {
        self.take.status(
            self.stream,
            None,
            overruns_now.saturating_sub(self.overruns_at_start),
        )
    }

    pub(crate) fn finish(self, overruns_now: u64) -> RecordingStatus {
        let Self {
            stream,
            tap,
            mut take,
            overruns_at_start,
            ..
        } = self;
        drop(tap);
        take.finish();
        take.status(stream, None, overruns_now.saturating_sub(overruns_at_start))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BasebandPlan {
    pub(crate) stream: u32,
    pub(crate) sample_rate: f64,
    device_rate: f64,
    pub(crate) center_hz: f64,
    hardware: String,
}

#[derive(Default)]
pub(crate) struct BasebandSinks {
    pub(crate) recording: Option<ChannelBasebandRecording>,
    pub(crate) export: Option<NetworkExportState>,
    /// The radio's overruns when the sinks were let go.
    overruns: u64,
}

impl BasebandSinks {
    pub(crate) fn is_empty(&self) -> bool {
        self.recording.is_none() && self.export.is_none()
    }
}

impl DeviceSetState {
    pub(crate) fn baseband_plan(&self, ds: u32, ch: u32) -> Result<BasebandPlan, EngineError> {
        if self.status != DeviceSetStatus::Running {
            return Err(EngineError::Recording(
                "device set is not running".to_string(),
            ));
        }
        let channel = self
            .channels
            .iter()
            .find(|c| c.id == ch)
            .ok_or(EngineError::ChannelNotFound(ch, ds))?;
        descriptor_for(&channel.settings.params)?;
        let device_rate = self.lane_rate(channel.stream);
        Ok(BasebandPlan {
            stream: channel.stream,
            sample_rate: sdrmm_decoder::input_rate(&channel.settings.params),
            device_rate,
            center_hz: channel.settings.frequency_hz,
            hardware: self.info.label.clone(),
        })
    }

    pub(crate) fn release_baseband_sinks(&mut self, ch: u32, stream: u32) -> BasebandSinks {
        let recording = self.baseband_recordings.remove(&ch);
        if recording.is_some() {
            self.send_dsp(stream, DspCommand::StopBasebandRecording { id: ch });
        }
        let export = self.channel_exports.remove(&ch);
        if export.is_some() {
            self.send_dsp(stream, DspCommand::StopBasebandExport { id: ch });
        }
        BasebandSinks {
            recording,
            export,
            overruns: self.overruns_total(),
        }
    }
}

impl Engine {
    pub(crate) fn close_baseband_sinks(&self, ds: u32, ch: u32, sinks: BasebandSinks, why: &str) {
        if sinks.is_empty() {
            return;
        }
        tracing::info!(ds, channel = ch, "baseband sinks stopped: {why}");
        let BasebandSinks {
            recording,
            export,
            overruns,
        } = sinks;
        if let Some(export) = export {
            self.end_export(export);
        }
        let Some(recording) = recording else {
            return;
        };
        let status = recording.finish(overruns);
        self.ended(
            Taken::ChannelBaseband {
                device_set: ds,
                channel: ch,
            },
            status.error,
        );
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::Recordings,
        });
    }

    fn channel_baseband(&self, ds: u32, ch: u32) -> Result<BasebandPlan, EngineError> {
        let inner = self.lock();
        let state = inner
            .device_sets
            .get(&ds)
            .ok_or(EngineError::DeviceSetNotFound(ds))?;
        state.baseband_plan(ds, ch)
    }

    pub fn start_channel_baseband_recording(
        &self,
        ds: u32,
        ch: u32,
    ) -> Result<RecordingStatus, EngineError> {
        let status = until_committed(
            || self.arm_channel_baseband(ds, ch),
            |armed| self.commit_channel_baseband(ds, ch, armed),
        )?;
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::DeviceSet(ds),
        });
        Ok(status)
    }

    pub(crate) fn arm_channel_baseband(
        &self,
        ds: u32,
        ch: u32,
    ) -> Result<BasebandArm, EngineError> {
        let plan = {
            let inner = self.lock();
            let state = inner
                .device_sets
                .get(&ds)
                .ok_or(EngineError::DeviceSetNotFound(ds))?;
            let plan = state.baseband_plan(ds, ch)?;
            if state.baseband_recordings.contains_key(&ch) {
                return Err(EngineError::Recording(
                    "this channel's baseband is already recording".to_string(),
                ));
            }
            plan
        };
        let take = recording::arm(
            self.recordings_dir.as_deref(),
            &IqTake {
                prefix: format!("bb_{ds}_{ch}"),
                stream: plan.stream,
                sample_rate: plan.sample_rate,
                center_hz: plan.center_hz,
                hardware: &plan.hardware,
                arrival_rate: plan.device_rate,
            },
        )?;
        Ok(BasebandArm { take, plan })
    }

    pub(crate) fn commit_channel_baseband(
        &self,
        ds: u32,
        ch: u32,
        armed: BasebandArm,
    ) -> Result<RecordingStatus, Refused> {
        let mut inner = self.lock();
        let state = inner.device_sets.get_mut(&ds).ok_or(Refused::Moved)?;
        if state.baseband_recordings.contains_key(&ch)
            || state.baseband_plan(ds, ch).ok().as_ref() != Some(&armed.plan)
        {
            return Err(Refused::Moved);
        }
        let stream = armed.plan.stream;
        let (tap, take) = armed.take.commit();
        let recording = ChannelBasebandRecording {
            stream,
            tap: tap.clone(),
            take,
            overruns_at_start: state.overruns_total(),
            samples_seen: 0,
            error_seen: false,
        };
        let status = recording.status(state.overruns_total());
        state.baseband_recordings.insert(ch, recording);
        state.send_dsp(stream, DspCommand::StartBasebandRecording { id: ch, tap });
        inner.revision += 1;
        Ok(status)
    }

    pub fn stop_channel_baseband_recording(
        &self,
        ds: u32,
        ch: u32,
    ) -> Result<RecordingStatus, EngineError> {
        let (recording, overruns) = {
            let mut inner = self.lock();
            let state = inner
                .device_sets
                .get_mut(&ds)
                .ok_or(EngineError::DeviceSetNotFound(ds))?;
            let Some(recording) = state.baseband_recordings.remove(&ch) else {
                return Err(EngineError::Recording(
                    "this channel's baseband is not recording".to_string(),
                ));
            };
            state.send_dsp(
                recording.stream,
                DspCommand::StopBasebandRecording { id: ch },
            );
            let overruns = state.overruns_total();
            inner.revision += 1;
            (recording, overruns)
        };
        let status = recording.finish(overruns);
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::DeviceSet(ds),
        });
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::Recordings,
        });
        Ok(status)
    }

    pub fn start_channel_network_export(
        &self,
        ds: u32,
        ch: u32,
        node: String,
        settings: NetworkExportSettings,
    ) -> Result<NetworkExportStatus, EngineError> {
        check_export_request(&node, &settings)?;
        let plan = self.channel_baseband(ds, ch)?;
        {
            let inner = self.lock();
            let state = inner
                .device_sets
                .get(&ds)
                .ok_or(EngineError::DeviceSetNotFound(ds))?;
            if state.channel_exports.contains_key(&ch) {
                return Err(EngineError::NetworkExport(
                    "this channel is already being exported".to_owned(),
                ));
            }
        }
        let network_export::Started { armed, shared } = network_export::start(&settings)?;
        let status = {
            let mut inner = self.lock();
            match inner.device_sets.get_mut(&ds) {
                Some(state)
                    if !state.channel_exports.contains_key(&ch)
                        && state.baseband_plan(ds, ch).ok().as_ref() == Some(&plan) =>
                {
                    let ((tap, refeed), writer) = armed.commit();
                    let export = NetworkExportState {
                        clients_seen: 0,
                        node,
                        stream: plan.stream,
                        settings,
                        sample_rate: plan.sample_rate.round() as u64,
                        center_hz: plan.center_hz.round() as i64,
                        shared,
                        refeed: Some(refeed),
                        writer,
                        overruns_at_start: state.overruns_total(),
                        samples_seen: 0,
                        error_seen: false,
                    };
                    let status = export.status(state.overruns_total());
                    state.channel_exports.insert(ch, export);
                    state.send_dsp(plan.stream, DspCommand::StartBasebandExport { id: ch, tap });
                    inner.revision += 1;
                    Some(status)
                }
                _ => None,
            }
        };
        let status = status.ok_or_else(|| {
            EngineError::NetworkExport("the channel went away before its export started".to_owned())
        })?;
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::DeviceSet(ds),
        });
        Ok(status)
    }

    pub fn stop_channel_network_export(
        &self,
        ds: u32,
        ch: u32,
        node: &str,
    ) -> Result<NetworkExportStatus, EngineError> {
        let (mut export, overruns) = {
            let mut inner = self.lock();
            let state = inner
                .device_sets
                .get_mut(&ds)
                .ok_or(EngineError::DeviceSetNotFound(ds))?;
            let Some(active) = state.channel_exports.get(&ch) else {
                return Err(EngineError::NetworkExport(
                    "this channel is not being exported".to_owned(),
                ));
            };
            if active.node != node {
                return Err(EngineError::NetworkExport(format!(
                    "this channel's export belongs to node `{}`",
                    active.node
                )));
            }
            let Some(export) = state.channel_exports.remove(&ch) else {
                return Err(EngineError::NetworkExport(
                    "the export vanished while stopping".to_owned(),
                ));
            };
            state.send_dsp(export.stream, DspCommand::StopBasebandExport { id: ch });
            let overruns = state.overruns_total();
            inner.revision += 1;
            (export, overruns)
        };
        export.join();
        let status = export.status(overruns);
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::DeviceSet(ds),
        });
        Ok(status)
    }
}
