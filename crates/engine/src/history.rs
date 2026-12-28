use sdrmm_device::memory::{self, Memory};
use sdrmm_wire::{
    DeviceSetStatus, MAX_PRE_ROLL_BYTES, MAX_PRE_ROLL_S, MIN_PRE_ROLL_S, PreRollStatus,
    RecordingStatus, ServerEvent, StateScope, pre_roll_capacity_samples,
};

use sdrmm_recorder::take_files;

use crate::{
    DeviceSetState, Engine, EngineError, Inner, TIME_MACHINE_STOP_POLL, TIME_MACHINE_STOP_POLLS,
    armed::{Armed, Refused, Writer, until_committed},
    reattach::SWEEPING,
    recording,
    runtime::DspCommand,
    sample_rate_of, time_machine,
    time_machine::{
        TimeMachineCommand, TimeMachineControl, TimeMachineHandle, TimeMachineRefeed,
        TimeMachineShared, TimeMachineTap,
    },
};

/// What pre-rolls leave to everything else on a machine that tells what it has left.
const MEMORY_RESERVE: u64 = 256 << 20;

/// Memory the armed pre-rolls take: all of it once full, and what they hold so far.
#[derive(Clone, Copy, Debug, Default)]
struct Taken {
    full: u64,
    now: u64,
}

/// The most bytes another pre-roll may take: all of them share a quarter of the memory and stay
/// within what is left.
fn room(memory: Option<Memory>, taken: Taken) -> u64 {
    let Some(memory) = memory else {
        return MAX_PRE_ROLL_BYTES;
    };
    let promised = taken.full.saturating_sub(taken.now) + MEMORY_RESERVE;
    let left = memory
        .available
        .map_or(u64::MAX, |available| available.saturating_sub(promised));
    (memory.total / 4)
        .saturating_sub(taken.full)
        .min(left)
        .min(MAX_PRE_ROLL_BYTES)
}

fn fits(pre_roll_s: u32, rate: f64, room: u64) -> Result<u64, EngineError> {
    let capacity = pre_roll_capacity_samples(pre_roll_s, rate);
    let bytes = capacity * sdrmm_recorder::BYTES_PER_SAMPLE;
    if bytes > room {
        return Err(EngineError::Recording(format!(
            "{pre_roll_s} s at {:.3} MS/s needs {} MiB of memory, above the {} MiB a pre-roll \
             may take: this radio's rate leaves room for {:.0} s",
            rate / 1e6,
            bytes.div_ceil(1 << 20),
            room >> 20,
            (room as f64 / (rate * sdrmm_recorder::BYTES_PER_SAMPLE as f64)).floor(),
        )));
    }
    Ok(capacity)
}

pub(crate) struct TimeMachineCapture {
    pub(crate) file: String,
    pub(crate) started_at: String,
    pub(crate) overruns_at_start: u64,
}

pub(crate) struct TimeMachineState {
    pub(crate) node: String,
    pub(crate) stream: u32,
    pub(crate) pre_roll_s: u32,
    pub(crate) sample_rate: u64,
    pub(crate) center_hz: i64,
    pub(crate) handle: TimeMachineHandle,
    pub(crate) control: TimeMachineControl,
    pub(crate) keeper: Writer,
    /// Gone once the keeper is to end.
    pub(crate) refeed: Option<TimeMachineRefeed>,
    /// The feed queued for a radio that is gone.
    pub(crate) parked: Option<TimeMachineTap>,
    pub(crate) capture: Option<TimeMachineCapture>,
    pub(crate) overruns_at_start: u64,
    pub(crate) held_seen: u64,
    pub(crate) error_seen: bool,
}

impl TimeMachineState {
    pub(crate) fn status(&self, overruns_now: u64) -> PreRollStatus {
        let shared = self.handle.shared();
        PreRollStatus {
            node: self.node.clone(),
            stream: self.stream,
            pre_roll_s: self.pre_roll_s,
            sample_rate: self.sample_rate,
            center_hz: self.center_hz,
            held_samples: shared.held(),
            capacity_samples: self.handle.capacity(),
            overruns: overruns_now.saturating_sub(self.overruns_at_start),
            capture: self.capture.as_ref().map(|capture| RecordingStatus {
                file: capture.file.clone(),
                stream: self.stream,
                node: None,
                started_at: capture.started_at.clone(),
                samples: shared.captured(),
                bytes: shared.captured_bytes(),
                overruns: overruns_now.saturating_sub(capture.overruns_at_start),
                error: None,
            }),
            error: shared.error(),
        }
    }

    fn taken(&self) -> Taken {
        Taken {
            full: self.handle.capacity() * sdrmm_recorder::BYTES_PER_SAMPLE,
            now: self.handle.shared().held() * sdrmm_recorder::BYTES_PER_SAMPLE,
        }
    }

    /// Lets go of the keeper's feeds and waits for it to close what it was writing.
    pub(crate) fn finish(&mut self) {
        self.parked = None;
        self.refeed = None;
        self.keeper.finish();
    }
}

/// A history keeper armed for a radio, with what the radio looked like then.
pub(crate) struct HistoryArm {
    pub(crate) handle: TimeMachineHandle,
    armed: Armed<(TimeMachineTap, TimeMachineRefeed)>,
    stream: u32,
    pre_roll_s: u32,
    rate: f64,
    center: f64,
    memory: Option<Memory>,
}

fn taken(inner: &Inner) -> Taken {
    inner
        .device_sets
        .values()
        .filter_map(|state| state.pre_roll.as_ref())
        .map(TimeMachineState::taken)
        .fold(Taken::default(), |sum, held| Taken {
            full: sum.full + held.full,
            now: sum.now + held.now,
        })
}

fn await_finalized(shared: &TimeMachineShared, node: &str) {
    for _ in 0..TIME_MACHINE_STOP_POLLS {
        if !shared.capturing() {
            return;
        }
        std::thread::sleep(TIME_MACHINE_STOP_POLL);
    }
    tracing::warn!(
        node,
        "the time machine capture is still finalizing; its file lands when the keeper is done"
    );
}

fn held() -> EngineError {
    EngineError::Recording("a recorder is already holding this radio's pre-roll".to_owned())
}

fn radio_stopped() -> Refused {
    EngineError::Recording("the radio stopped before its pre-roll could be held".to_owned()).into()
}

fn named(node: &str) -> Result<(), EngineError> {
    if node.is_empty() || node.len() > sdrmm_wire::patch::MAX_NODE_ID_LEN {
        return Err(EngineError::Recording(
            "node id is empty or too long".to_owned(),
        ));
    }
    Ok(())
}

impl Engine {
    pub fn arm_pre_roll(
        &self,
        ds: u32,
        node: &str,
        stream: u32,
        pre_roll_s: u32,
    ) -> Result<PreRollStatus, EngineError> {
        named(node)?;
        let status = self.arm_history(ds, node, stream, pre_roll_s)?;
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::DeviceSet(ds),
        });
        Ok(status)
    }

    pub fn drop_pre_roll(&self, ds: u32, node: &str) -> Result<PreRollStatus, EngineError> {
        named(node)?;
        let status = self.disarm_history(ds, node)?;
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::DeviceSet(ds),
        });
        Ok(status)
    }

    pub fn start_pre_roll_capture(
        &self,
        ds: u32,
        node: &str,
    ) -> Result<PreRollStatus, EngineError> {
        named(node)?;
        let status = self.capture_time_machine(ds, node)?;
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::DeviceSet(ds),
        });
        Ok(status)
    }

    pub fn stop_pre_roll_capture(&self, ds: u32, node: &str) -> Result<PreRollStatus, EngineError> {
        named(node)?;
        let status = self.stop_time_machine_capture(ds, node)?;
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::DeviceSet(ds),
        });
        Ok(status)
    }

    fn arm_history(
        &self,
        ds: u32,
        node: &str,
        stream: u32,
        pre_roll_s: u32,
    ) -> Result<PreRollStatus, EngineError> {
        until_committed(
            || self.arm_time_machine(ds, stream, pre_roll_s),
            |armed| self.commit_time_machine(ds, node, armed),
        )
    }

    pub(crate) fn arm_time_machine(
        &self,
        ds: u32,
        stream: u32,
        pre_roll_s: u32,
    ) -> Result<HistoryArm, EngineError> {
        if !(MIN_PRE_ROLL_S..=MAX_PRE_ROLL_S).contains(&pre_roll_s) {
            return Err(EngineError::Recording(format!(
                "a pre-roll of {pre_roll_s} s is outside {MIN_PRE_ROLL_S}..={MAX_PRE_ROLL_S} s"
            )));
        }
        let memory = memory::read();
        let (rate, center, room) = {
            let inner = self.lock();
            let state = inner
                .device_sets
                .get(&ds)
                .ok_or(EngineError::DeviceSetNotFound(ds))?;
            state.check_physical(stream)?;
            if state.pre_roll.is_some() {
                return Err(held());
            }
            if state.runtime.sweeping() {
                return Err(EngineError::Recording(SWEEPING.to_owned()));
            }
            if state.status != DeviceSetStatus::Running {
                return Err(EngineError::Recording(
                    "device set is not running".to_owned(),
                ));
            }
            let room = room(memory, taken(&inner));
            (
                sample_rate_of(&state.settings),
                state.lane_center(stream),
                room,
            )
        };
        let capacity = fits(pre_roll_s, rate, room)?;
        let (handle, armed) = time_machine::start(capacity, rate, center)?;
        Ok(HistoryArm {
            handle,
            armed,
            stream,
            pre_roll_s,
            rate,
            center,
            memory,
        })
    }

    pub(crate) fn commit_time_machine(
        &self,
        ds: u32,
        node: &str,
        armed: HistoryArm,
    ) -> Result<PreRollStatus, Refused> {
        let mut inner = self.lock();
        let room = room(armed.memory, taken(&inner));
        let state = inner.device_sets.get_mut(&ds).ok_or_else(radio_stopped)?;
        if state.rate_patches > 0 {
            return Err(EngineError::Recording(
                "a sample-rate change is in flight; retry once it completes".to_owned(),
            )
            .into());
        }
        if state.pre_roll.is_some() {
            return Err(held().into());
        }
        fits(armed.pre_roll_s, armed.rate, room)?;
        if state.status != DeviceSetStatus::Running
            || state.check_physical(armed.stream).is_err()
            || sample_rate_of(&state.settings) != armed.rate
        {
            return Err(radio_stopped());
        }
        let HistoryArm {
            handle,
            armed,
            stream,
            pre_roll_s,
            rate,
            center,
            memory: _,
        } = armed;
        let ((tap, refeed), keeper) = armed.commit();
        let control = handle.control();
        let history = TimeMachineState {
            node: node.to_owned(),
            stream,
            pre_roll_s,
            sample_rate: rate.round() as u64,
            center_hz: center.round() as i64,
            handle,
            control,
            keeper,
            refeed: Some(refeed),
            parked: None,
            capture: None,
            overruns_at_start: state.overruns_total(),
            held_seen: 0,
            error_seen: false,
        };
        let status = history.status(state.overruns_total());
        state.pre_roll = Some(history);
        state.send_dsp(stream, DspCommand::StartTimeMachine { tap: Box::new(tap) });
        inner.revision += 1;
        Ok(status)
    }

    fn capture_time_machine(&self, ds: u32, node: &str) -> Result<PreRollStatus, EngineError> {
        let (control, shared, rate, center, hardware, stream) = {
            let inner = self.lock();
            let state = inner
                .device_sets
                .get(&ds)
                .ok_or(EngineError::DeviceSetNotFound(ds))?;
            let history = Self::history_of(state, node)?;
            if history.capture.is_some() {
                return Err(EngineError::Recording(
                    "the time machine is already laying down a capture".to_owned(),
                ));
            }
            (
                history.control.clone(),
                history.handle.shared().clone(),
                history.sample_rate as f64,
                history.center_hz as f64,
                state.info.label.clone(),
                history.stream,
            )
        };
        let dir = recording::ready_dir(self.recordings_dir.as_deref())?;
        let started_at = jiff::Timestamp::now();
        let (writer, file) = recording::create_writer(
            dir,
            &format!("tm_{ds}"),
            stream,
            started_at,
            rate,
            center,
            &hardware,
        )?;
        let files = take_files(writer.stem()).into();
        shared.expect_capture();
        Armed::holding(writer, files)
            .feed(|writer| {
                control
                    .send(TimeMachineCommand::Capture(Box::new(writer)))
                    .ok()
            })
            .map_err(|_unsent| EngineError::Recording("the history keeper stopped".to_owned()))?;
        let status = {
            let mut inner = self.lock();
            let state = inner
                .device_sets
                .get_mut(&ds)
                .ok_or(EngineError::DeviceSetNotFound(ds))?;
            let overruns = state.overruns_total();
            let Some(history) = state.pre_roll.as_mut() else {
                return Err(EngineError::Recording(
                    "the time machine was disarmed while its capture started".to_owned(),
                ));
            };
            history.capture = Some(TimeMachineCapture {
                file,
                started_at: started_at.to_string(),
                overruns_at_start: overruns,
            });
            let status = history.status(overruns);
            inner.revision += 1;
            status
        };
        Ok(status)
    }

    fn stop_time_machine_capture(&self, ds: u32, node: &str) -> Result<PreRollStatus, EngineError> {
        let shared = {
            let inner = self.lock();
            let state = inner
                .device_sets
                .get(&ds)
                .ok_or(EngineError::DeviceSetNotFound(ds))?;
            let history = Self::history_of(state, node)?;
            if history.capture.is_none() {
                return Err(EngineError::Recording(
                    "the time machine is not laying down a capture".to_owned(),
                ));
            }
            history.control.send(TimeMachineCommand::Stop)?;
            history.handle.shared().clone()
        };
        await_finalized(&shared, node);
        let status = {
            let mut inner = self.lock();
            let state = inner
                .device_sets
                .get_mut(&ds)
                .ok_or(EngineError::DeviceSetNotFound(ds))?;
            let overruns = state.overruns_total();
            let Some(history) = state.pre_roll.as_mut() else {
                return Err(EngineError::Recording(
                    "the time machine was disarmed while its capture stopped".to_owned(),
                ));
            };
            let status = history.status(overruns);
            history.capture = None;
            inner.revision += 1;
            status
        };
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::Recordings,
        });
        Ok(status)
    }

    fn disarm_history(&self, ds: u32, node: &str) -> Result<PreRollStatus, EngineError> {
        let (mut history, overruns) = {
            let mut inner = self.lock();
            let state = inner
                .device_sets
                .get_mut(&ds)
                .ok_or(EngineError::DeviceSetNotFound(ds))?;
            let owner = state.pre_roll.as_ref().map(|history| history.node.clone());
            match owner {
                Some(owner) if owner == node => {}
                Some(owner) => {
                    return Err(EngineError::Recording(format!(
                        "the time machine belongs to node `{owner}`"
                    )));
                }
                None => {
                    return Err(EngineError::Recording(
                        "no time machine is holding this radio's history".to_owned(),
                    ));
                }
            }
            let Some(history) = state.pre_roll.take() else {
                return Err(EngineError::Recording(
                    "the time machine vanished while disarming".to_owned(),
                ));
            };
            state.send_dsp(history.stream, DspCommand::StopTimeMachine);
            let overruns = state.overruns_total();
            inner.revision += 1;
            (history, overruns)
        };
        let captured = history.capture.is_some();
        history.finish();
        let status = history.status(overruns);
        if captured {
            self.emit(ServerEvent::StateChanged {
                scope: StateScope::Recordings,
            });
        }
        Ok(status)
    }

    fn history_of<'a>(
        state: &'a DeviceSetState,
        node: &str,
    ) -> Result<&'a TimeMachineState, EngineError> {
        let history = state.pre_roll.as_ref().ok_or_else(|| {
            EngineError::Recording("no time machine is holding this radio's history".to_owned())
        })?;
        if history.node == node {
            Ok(history)
        } else {
            Err(EngineError::Recording(format!(
                "the time machine belongs to node `{}`",
                history.node
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1 << 30;

    #[test]
    fn pre_rolls_share_a_quarter_of_the_memory() {
        for (total, expected) in [
            (GIB, 256),
            (2 * GIB, 512),
            (4 * GIB, 1024),
            (16 * GIB, 1024),
        ] {
            assert_eq!(
                room(
                    Some(Memory {
                        total,
                        available: None
                    }),
                    Taken::default()
                ) >> 20,
                expected
            );
        }
        assert_eq!(room(None, Taken::default()), MAX_PRE_ROLL_BYTES);
        let one = Taken {
            full: 300 << 20,
            now: 0,
        };
        assert_eq!(
            room(
                Some(Memory {
                    total: 2 * GIB,
                    available: None
                }),
                one
            ) >> 20,
            212
        );
        assert!(fits(10, 2_400_000.0, 212 << 20).is_ok());
        let refused = fits(10, 2_400_000.0, 100 << 20).unwrap_err().to_string();
        assert!(refused.contains("leaves room for 5 s"), "{refused}");
    }

    #[test]
    fn a_pre_roll_stays_within_what_is_left() {
        let left = Some(Memory {
            total: 16 * GIB,
            available: Some(GIB),
        });
        assert_eq!(room(left, Taken::default()) >> 20, 768);
        let filling = Taken {
            full: 400 << 20,
            now: 100 << 20,
        };
        assert_eq!(room(left, filling) >> 20, 468, "the rest is still to come");
        assert_eq!(
            room(
                Some(Memory {
                    total: 16 * GIB,
                    available: Some(1 << 20)
                }),
                Taken::default()
            ),
            0
        );
    }
}
