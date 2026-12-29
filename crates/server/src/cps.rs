use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, TryLockError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use sdrmm_cps::{
    CpsError, Image, Progress, RadioModel, SerialBackend, SerialLink, SystemSerial,
    TransferControl,
    crew::not_ready,
    model,
    operator::apply_user,
    programmer::{self, Host, Order},
};
use sdrmm_wire::{
    cps::ConversionReport, cps::CpsCodeplugRequest, cps::CpsGroupWriteRequest, cps::CpsJob,
    cps::CpsJobKind, cps::CpsJobState, cps::CpsPort, cps::CpsUser, cps::GroupRadioState,
    cps::RadioIdent,
};

use crate::{
    store::{Store, StoreError},
    supervise::{self, Panicked, run_job},
};

mod group;

pub(crate) use group::groups;

const JOB_HISTORY: usize = 32;

#[derive(Debug, thiserror::Error)]
pub(crate) enum CpsJobError {
    #[error("{0}")]
    Radio(#[from] CpsError),
    #[error("{0}")]
    Store(#[from] StoreError),
    #[error("another radio transfer is already running")]
    Busy,
    #[error("job {0} not found")]
    NotFound(u64),
    #[error("job {0} has already finished")]
    Finished(u64),
    #[error("a write needs `confirm` set, because it replaces what the radio holds")]
    Unconfirmed,
    #[error("codeplug {0} holds no radio image this version can restore")]
    NoStoredImage(i64),
    #[error("{}", not_ready(*.0))]
    NotReady(GroupRadioState),
    #[error("the transfer failed unexpectedly: {0}")]
    Crashed(#[from] Panicked),
    #[error("the transfer could not start: {0}")]
    Unstarted(#[from] std::io::Error),
}

struct Entry {
    job: Mutex<CpsJob>,
    cancel: AtomicBool,
}

impl Entry {
    /// A transfer that died holding the job still leaves it readable and able to finish.
    fn lock(&self) -> MutexGuard<'_, CpsJob> {
        self.job.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One transfer on one port.
struct Line<'a> {
    hub: &'a CpsHub,
    port: &'a str,
    entry: Option<&'a Entry>,
    /// The radio a write goes to, whose stored state the write settles.
    radio: Option<(&'a Store, i64)>,
}

impl TransferControl for Line<'_> {
    fn cancelled(&self) -> bool {
        self.entry
            .is_some_and(|entry| entry.cancel.load(Ordering::Relaxed))
    }

    fn report(&self, progress: Progress) {
        self.change(|job| {
            job.step = progress.step;
            job.done_bytes = progress.done;
            job.total_bytes = progress.total;
        });
    }
}

impl Line<'_> {
    fn change(&self, change: impl FnOnce(&mut CpsJob)) {
        if let Some(entry) = self.entry {
            change(&mut entry.lock());
        }
    }
}

impl Host for Line<'_> {
    type Error = CpsJobError;

    fn open(&self, baud: u32) -> Result<Box<dyn SerialLink>, CpsError> {
        self.hub
            .backend
            .open(self.port, baud)
            .map_err(CpsError::Transport)
    }

    fn pause(&self, time: Duration) {
        (self.hub.pause)(time);
    }

    fn waiting(&self) {
        self.change(|job| "waiting for the radio".clone_into(&mut job.step));
    }

    fn met(&self, ident: &RadioIdent) {
        self.change(|job| job.radio = Some(ident.clone()));
    }

    fn fitted(&self, report: ConversionReport) {
        self.change(|job| job.report = Some(report));
    }

    fn overwriting(&self) -> Result<(), CpsJobError> {
        if let Some((store, device)) = self.radio {
            store.forget_cps_written(device)?;
        }
        Ok(())
    }
}

pub(crate) struct CpsHub {
    jobs: Mutex<BTreeMap<u64, Arc<Entry>>>,
    next_id: AtomicU64,
    backend: Arc<dyn SerialBackend>,
    port_gate: Mutex<()>,
    pause: fn(Duration),
}

impl Default for CpsHub {
    fn default() -> Self {
        Self {
            jobs: Mutex::new(BTreeMap::new()),
            next_id: AtomicU64::new(1),
            backend: Arc::new(SystemSerial),
            port_gate: Mutex::new(()),
            pause: std::thread::sleep,
        }
    }
}

impl CpsHub {
    #[cfg(test)]
    pub(crate) fn with_backend(backend: Arc<dyn SerialBackend>) -> Self {
        Self {
            backend,
            pause: |_| {},
            ..Self::default()
        }
    }

    pub(crate) fn ports(&self) -> Result<(Vec<CpsPort>, Vec<String>), CpsJobError> {
        let ports = self.backend.ports().map_err(CpsError::Transport)?;
        Ok(sdrmm_cps::discovery::partition(ports, sdrmm_cps::models()))
    }

    pub(crate) fn identify(&self, model_id: &str, port: &str) -> Result<RadioIdent, CpsJobError> {
        let radio = Self::model(model_id)?;
        let _busy = self.hold_port()?;
        let line = Line {
            hub: self,
            port,
            entry: None,
            radio: None,
        };
        programmer::identify(radio, &line)
    }

    pub(crate) fn jobs(&self) -> Vec<CpsJob> {
        let jobs = self.lock();
        jobs.values().map(|entry| entry.lock().clone()).collect()
    }

    pub(crate) fn job(&self, id: u64) -> Result<CpsJob, CpsJobError> {
        let jobs = self.lock();
        jobs.get(&id)
            .map(|entry| entry.lock().clone())
            .ok_or(CpsJobError::NotFound(id))
    }

    pub(crate) fn cancel(&self, id: u64) -> Result<CpsJob, CpsJobError> {
        let entry = {
            let jobs = self.lock();
            jobs.get(&id).cloned().ok_or(CpsJobError::NotFound(id))?
        };
        let finished = entry.lock().state.is_final();
        if finished {
            return Err(CpsJobError::Finished(id));
        }
        entry.cancel.store(true, Ordering::Relaxed);
        self.job(id)
    }

    fn model(id: &str) -> Result<&'static dyn RadioModel, CpsJobError> {
        model(id).ok_or_else(|| CpsJobError::Radio(CpsError::UnknownModel(id.to_owned())))
    }

    fn hold_port(&self) -> Result<MutexGuard<'_, ()>, CpsJobError> {
        match self.port_gate.try_lock() {
            Ok(held) => Ok(held),
            Err(TryLockError::Poisoned(poisoned)) => Ok(poisoned.into_inner()),
            Err(TryLockError::WouldBlock) => Err(CpsJobError::Busy),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<u64, Arc<Entry>>> {
        self.jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn register(&self, job: &CpsJob) -> Arc<Entry> {
        let entry = Arc::new(Entry {
            job: Mutex::new(job.clone()),
            cancel: AtomicBool::new(false),
        });
        let mut jobs = self.lock();
        jobs.insert(job.id, entry.clone());
        while jobs.len() > JOB_HISTORY {
            let Some(oldest) = jobs
                .iter()
                .filter(|(_, entry)| entry.lock().state.is_final())
                .map(|(id, _)| *id)
                .next()
            else {
                break;
            };
            jobs.remove(&oldest);
        }
        entry
    }

    fn new_job(&self, kind: CpsJobKind, model_id: &str, port: &str) -> CpsJob {
        CpsJob {
            id: self.next_id.fetch_add(1, Ordering::Relaxed),
            kind,
            model_id: model_id.to_owned(),
            port: port.to_owned(),
            state: CpsJobState::Running,
            step: "opening".to_owned(),
            done_bytes: 0,
            total_bytes: 0,
            started_at: crate::store::rfc3339_now(),
            finished_at: None,
            device_id: None,
            codeplug_id: None,
            radio: None,
            report: None,
            error: None,
        }
    }

    pub(crate) fn read(
        self: &Arc<Self>,
        store: &Arc<Store>,
        model_id: &str,
        port: &str,
        name: &str,
        device_id: Option<i64>,
        user_id: Option<i64>,
    ) -> Result<CpsJob, CpsJobError> {
        let radio = Self::model(model_id)?;
        let mut job = self.new_job(CpsJobKind::Read, model_id, port);
        job.device_id = device_id;
        job.total_bytes = radio.transfer_bytes();
        let entry = self.register(&job);
        let hub = self.clone();
        let store = store.clone();
        let name = name.to_owned();
        let port = port.to_owned();
        let model_id = model_id.to_owned();
        transfer(entry.clone(), move || {
            hub.run_read(
                radio, &store, &port, &name, &model_id, device_id, user_id, &entry,
            )
        });
        Ok(job)
    }

    #[allow(clippy::too_many_arguments)]
    fn run_read(
        &self,
        radio: &'static dyn RadioModel,
        store: &Store,
        port: &str,
        name: &str,
        model_id: &str,
        device_id: Option<i64>,
        user_id: Option<i64>,
        entry: &Arc<Entry>,
    ) -> Result<(), CpsJobError> {
        let _busy = self.hold_port()?;
        let line = Line {
            hub: self,
            port,
            entry: Some(entry),
            radio: None,
        };
        let (codeplug, image) = programmer::read(radio, &line)?;
        let id = store.store_cps_codeplug(
            &CpsCodeplugRequest {
                name: name.to_owned(),
                model_id: model_id.to_owned(),
                device_id,
                user_id,
                codeplug,
            },
            Some(&image.to_bytes()),
        )?;
        entry.lock().codeplug_id = Some(id);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn write(
        self: &Arc<Self>,
        store: &Arc<Store>,
        model_id: &str,
        port: &str,
        codeplug_id: i64,
        user: Option<CpsUser>,
        device_id: Option<i64>,
        confirm: bool,
        restore_image: bool,
    ) -> Result<CpsJob, CpsJobError> {
        if !confirm {
            return Err(CpsJobError::Unconfirmed);
        }
        let radio = Self::model(model_id)?;
        let mut codeplug = store.cps_codeplug(codeplug_id)?.codeplug;
        if let Some(user) = user {
            apply_user(&mut codeplug, &user);
        }
        let backup = restore_image
            .then(|| stored_image(store, radio, codeplug_id))
            .transpose()?;
        Ok(self.start_write(
            store,
            radio,
            port,
            Errand {
                order: Order {
                    codeplug,
                    backup,
                    fitted: None,
                },
                codeplug_id,
                device_id,
            },
        ))
    }

    /// Writes what a group shares to one of its radios, made out to the person who carries it.
    pub(crate) fn write_group_radio(
        self: &Arc<Self>,
        store: &Arc<Store>,
        group_id: i64,
        request: &CpsGroupWriteRequest,
    ) -> Result<CpsJob, CpsJobError> {
        if !request.confirm {
            return Err(CpsJobError::Unconfirmed);
        }
        let share = group::share(store, group_id, request.device_id)?;
        let radio = Self::model(&share.device.model_id)?;
        Ok(self.start_write(
            store,
            radio,
            &request.port,
            Errand {
                order: Order {
                    codeplug: share.codeplug,
                    backup: None,
                    fitted: Some(share.report),
                },
                codeplug_id: share.codeplug_id,
                device_id: Some(share.device.id),
            },
        ))
    }

    fn start_write(
        self: &Arc<Self>,
        store: &Arc<Store>,
        radio: &'static dyn RadioModel,
        port: &str,
        errand: Errand,
    ) -> CpsJob {
        let mut job = self.new_job(CpsJobKind::Write, &radio.descriptor().id, port);
        job.device_id = errand.device_id;
        job.codeplug_id = Some(errand.codeplug_id);
        job.total_bytes = radio.transfer_bytes();
        let entry = self.register(&job);
        let hub = self.clone();
        let store = store.clone();
        let port = port.to_owned();
        transfer(entry.clone(), move || {
            hub.run_write(&store, radio, &port, errand, &entry)
        });
        job
    }

    fn run_write(
        &self,
        store: &Store,
        radio: &'static dyn RadioModel,
        port: &str,
        errand: Errand,
        entry: &Arc<Entry>,
    ) -> Result<(), CpsJobError> {
        let _busy = self.hold_port()?;
        let Errand {
            order, device_id, ..
        } = errand;
        let written = serde_json::to_string(&order.codeplug).map_err(StoreError::from)?;
        let line = Line {
            hub: self,
            port,
            entry: Some(entry),
            radio: device_id.map(|device| (store, device)),
        };
        programmer::write(radio, &line, order)?;
        if let Some(device) = device_id {
            store.set_cps_written(device, port, &written)?;
        }
        Ok(())
    }
}

/// An order for a radio, and where it comes from in the library.
struct Errand {
    order: Order,
    codeplug_id: i64,
    device_id: Option<i64>,
}

fn stored_image(
    store: &Store,
    radio: &dyn RadioModel,
    codeplug_id: i64,
) -> Result<Image, CpsJobError> {
    store
        .cps_codeplug_image(codeplug_id)?
        .and_then(|bytes| programmer::restorable(radio, &bytes))
        .ok_or(CpsJobError::NoStoredImage(codeplug_id))
}

/// Runs a transfer to its end on a thread of its own.
fn transfer(entry: Arc<Entry>, work: impl FnOnce() -> Result<(), CpsJobError> + Send + 'static) {
    let unstarted = entry.clone();
    if let Err(error) = supervise::thread("radio transfer", move || settle(&entry, work)) {
        finish(&unstarted, Err(error.into()));
    }
}

/// A panic in the protocol or codec fails the job instead of leaving it running for good.
fn settle(entry: &Entry, work: impl FnOnce() -> Result<(), CpsJobError>) {
    finish(
        entry,
        run_job(work).unwrap_or_else(|panicked| Err(panicked.into())),
    );
}

fn failed(job: &mut CpsJob, error: String) {
    job.state = CpsJobState::Failed;
    "failed".clone_into(&mut job.step);
    job.error = Some(error);
}

fn finish(entry: &Entry, outcome: Result<(), CpsJobError>) {
    let mut job = entry.lock();
    job.finished_at = Some(crate::store::rfc3339_now());
    match outcome {
        Ok(()) => {
            job.state = CpsJobState::Done;
            "done".clone_into(&mut job.step);
            job.done_bytes = job.total_bytes;
        }
        Err(CpsJobError::Radio(error)) if error.is_cancelled() => {
            job.state = CpsJobState::Cancelled;
            "cancelled".clone_into(&mut job.step);
        }
        Err(error) => failed(&mut job, error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_poisoned_port_gate_is_recovered_rather_than_reported_busy() {
        let hub = CpsHub::default();
        let dead = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _held = hub.port_gate.lock().expect("a fresh gate");
            panic!("a transfer died holding the port");
        }));
        assert!(dead.is_err());
        assert!(hub.port_gate.is_poisoned());
        let held = hub.hold_port().expect("the gate is recovered, not refused");
        assert!(matches!(hub.hold_port(), Err(CpsJobError::Busy)));
        drop(held);
        drop(hub.hold_port().expect("free again"));
    }

    #[test]
    fn a_panicking_transfer_fails_its_job() {
        let hub = CpsHub::default();
        let entry = hub.register(&hub.new_job(CpsJobKind::Read, "model", "port"));

        settle(&entry, || panic!("bad image"));

        let job = entry.lock().clone();
        assert_eq!(job.state, CpsJobState::Failed);
        assert_eq!(
            job.error.as_deref(),
            Some("the transfer failed unexpectedly: bad image")
        );
        assert!(job.finished_at.is_some());
    }

    #[test]
    fn a_job_poisoned_mid_transfer_still_finishes() {
        let hub = CpsHub::default();
        let entry = hub.register(&hub.new_job(CpsJobKind::Write, "model", "port"));
        let dead = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _held = entry.job.lock().expect("a fresh job");
            panic!("a transfer died reporting progress");
        }));
        assert!(dead.is_err());

        finish(&entry, Ok(()));

        let id = entry.lock().id;
        assert_eq!(hub.job(id).expect("job").state, CpsJobState::Done);
    }
}
