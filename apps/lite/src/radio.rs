use std::{cell::RefCell, rc::Rc, sync::mpsc};

use serde_json::Value;
use zgui::prelude::*;
use zgui::reactive::LocalStorage;

use sdrmm_receiver::{Control, ControlId, Decodes, Receiver, freq};

/// The digit selected first: kilohertz.
const START_DIGIT: usize = freq::DIGITS - 4;

/// Where the channel sits, for the thread that meters it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tuning {
    pub hz: f64,
    pub band: Option<(f64, f64)>,
}

/// What the view tells its worker threads.
pub struct Links {
    pub tuning: mpsc::Receiver<Tuning>,
    pub cleared: mpsc::Receiver<()>,
}

/// The receiver on the UI thread, and the signals a view reads it through.
#[derive(Clone)]
pub struct Radio {
    receiver: Rc<RefCell<Receiver>>,
    tuning: mpsc::Sender<Tuning>,
    cleared: mpsc::Sender<()>,
    pub frequency: RwSignal<f64, LocalStorage>,
    pub band: RwSignal<Option<(f64, f64)>, LocalStorage>,
    pub controls: RwSignal<Vec<Control>, LocalStorage>,
    pub digit: RwSignal<usize, LocalStorage>,
    pub fault: RwSignal<Option<String>, LocalStorage>,
    pub decoder: RwSignal<String, LocalStorage>,
    pub pictures: RwSignal<bool, LocalStorage>,
    pub label: String,
}

impl Radio {
    pub fn new(receiver: Receiver) -> (Self, Links) {
        let (tuning, tuning_rx) = mpsc::channel();
        let (cleared, cleared_rx) = mpsc::channel();
        let radio = Self {
            frequency: RwSignal::new_local(receiver.frequency_hz()),
            band: RwSignal::new_local(None),
            controls: RwSignal::new_local(Vec::new()),
            digit: RwSignal::new_local(START_DIGIT),
            fault: RwSignal::new_local(None),
            decoder: RwSignal::new_local(String::new()),
            pictures: RwSignal::new_local(false),
            label: receiver.device().label.clone(),
            receiver: Rc::new(RefCell::new(receiver)),
            tuning,
            cleared,
        };
        radio.refresh(Ok(()));
        let links = Links {
            tuning: tuning_rx,
            cleared: cleared_rx,
        };
        (radio, links)
    }

    pub fn spectrum(
        &self,
    ) -> Result<
        tokio::sync::broadcast::Receiver<sdrmm_receiver::SpectrumSnapshot>,
        sdrmm_receiver::Error,
    > {
        self.receiver.borrow().spectrum()
    }

    pub fn decodes(&self) -> Decodes {
        self.receiver.borrow().decodes()
    }

    pub fn tune(&self, hz: f64) {
        let result = self.receiver.borrow_mut().tune(hz);
        self.refresh(result);
    }

    pub fn step_digit(&self, digit: usize, steps: i32) {
        self.tune(freq::step(self.frequency.get_untracked(), digit, steps));
    }

    pub fn set(&self, id: &ControlId, value: Value) {
        let before = self.receiver.borrow().mode().to_owned();
        let result = self.receiver.borrow_mut().set_control(id, value);
        if self.receiver.borrow().mode() != before && self.cleared.send(()).is_err() {
            tracing::warn!("the decoder thread is gone");
        }
        self.refresh(result);
    }

    /// The control `id` as it stands, for a widget that reads its value.
    pub fn control(&self, id: &ControlId) -> Option<Control> {
        self.controls
            .with(|controls| controls.iter().find(|control| &control.id == id).cloned())
    }

    /// Rechecks what can change behind the view's back: the speaker.
    pub fn poll_fault(&self) {
        let fault = self.receiver.borrow().speaker_fault();
        if fault.is_some() && fault != self.fault.get_untracked() {
            self.fault.set(fault);
        }
    }

    fn refresh(&self, result: Result<(), sdrmm_receiver::Error>) {
        let receiver = self.receiver.borrow();
        let tuning = Tuning {
            hz: receiver.frequency_hz(),
            band: receiver.band().map(|band| (band.low_hz, band.high_hz)),
        };
        if self.tuning.send(tuning).is_err() {
            tracing::warn!("the scope thread is gone");
        }
        self.frequency.set(tuning.hz);
        self.band.set(tuning.band);
        let controls = receiver.controls();
        if controls != self.controls.get_untracked() {
            self.controls.set(controls);
        }
        let descriptor = receiver.descriptor();
        self.decoder.set(
            descriptor
                .as_ref()
                .map_or_else(|| receiver.mode().to_owned(), |found| found.name.clone()),
        );
        self.pictures
            .set(descriptor.is_some_and(|found| found.has_video));
        self.fault.set(
            result
                .err()
                .map(|error| error.to_string())
                .or_else(|| receiver.speaker_fault()),
        );
    }
}
