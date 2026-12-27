use std::time::{Duration, Instant};

use ratatui::{
    DefaultTerminal,
    crossterm::event::{
        self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent,
        MouseEventKind,
    },
    layout::{Position, Rect},
};
use sdrmm_receiver::{
    Control, ControlId, Decodes, Receiver, SpectrumSnapshot, freq,
    palette::Palette,
    trace::{self, History, Meter, PeakHold, Range, Waterfall},
};
use tokio::sync::broadcast::{self, error::TryRecvError};

pub const START_VOLUME: f32 = 0.5;
/// Where a click lands: the nearest kilohertz.
const CLICK_SNAP_HZ: f64 = 1_000.0;
/// The digit selected first: kilohertz.
const START_DIGIT: usize = freq::DIGITS - 4;
/// SNR readings the trace beside the meter keeps.
const SNR_KEPT: usize = 64;
const LOG_PAGE: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Frequency,
    Control(usize),
}

/// Where the last frame put each thing a mouse can touch.
#[derive(Default)]
pub struct Hits {
    pub digits: Vec<(Rect, usize)>,
    pub controls: Vec<(Rect, usize)>,
    pub scope: Vec<Rect>,
    pub log: Rect,
}

pub struct App {
    pub receiver: Receiver,
    spectrum: broadcast::Receiver<SpectrumSnapshot>,
    pub latest: Option<SpectrumSnapshot>,
    pub controls: Vec<Control>,
    pub focus: Focus,
    pub digit: usize,
    pub entry: Option<String>,
    pub status: Option<String>,
    pub waterfall: Waterfall,
    pub palette: Palette,
    pub range: Range,
    pub columns: Vec<f32>,
    pub hold: PeakHold,
    pub meter: Meter,
    pub noise: Option<f32>,
    pub snr_history: History,
    pub decodes: Decodes,
    pub log_scroll: usize,
    pub hits: Hits,
    last_take: Option<Instant>,
    quit: bool,
}

impl App {
    pub fn new(receiver: Receiver) -> anyhow::Result<Self> {
        let spectrum = receiver.spectrum()?;
        let controls = receiver.controls();
        let decodes = receiver.decodes();
        Ok(Self {
            receiver,
            spectrum,
            latest: None,
            controls,
            focus: Focus::Frequency,
            digit: START_DIGIT,
            entry: None,
            status: None,
            waterfall: Waterfall::new(0, 0),
            palette: Palette::default(),
            range: Range::default(),
            columns: Vec::new(),
            hold: PeakHold::default(),
            meter: Meter::default(),
            noise: None,
            snr_history: History::new(SNR_KEPT),
            decodes,
            log_scroll: 0,
            hits: Hits::default(),
            last_take: None,
            quit: false,
        })
    }

    pub fn run(&mut self, terminal: &mut DefaultTerminal, frame: Duration) -> anyhow::Result<()> {
        let mut next = Instant::now();
        while !self.quit {
            self.drain_spectrum();
            self.decodes.drain();
            terminal.draw(|f| crate::view::draw(f, self))?;
            next += frame;
            let now = Instant::now();
            next = next.max(now);
            while event::poll(next - Instant::now().min(next))? {
                self.handle(&event::read()?);
                if self.quit || Instant::now() >= next {
                    break;
                }
            }
        }
        Ok(())
    }

    /// Sizes the waterfall to the scope: one column a cell, two rows a cell.
    pub fn fit(&mut self, width: usize, rows: usize) {
        if self.waterfall.width() != width || self.waterfall.height() != rows * 2 {
            self.waterfall = Waterfall::new(width, rows * 2);
            self.columns = vec![f32::NAN; width];
        }
    }

    fn drain_spectrum(&mut self) {
        loop {
            match self.spectrum.try_recv() {
                Ok(snapshot) => self.take(snapshot),
                Err(TryRecvError::Lagged(_)) => {}
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Closed) => {
                    self.status = Some("the radio closed".to_owned());
                    return;
                }
            }
        }
    }

    fn take(&mut self, snapshot: SpectrumSnapshot) {
        let now = Instant::now();
        let dt = self
            .last_take
            .map_or(0.0, |last| (now - last).as_secs_f32());
        self.last_take = Some(now);
        if !self.columns.is_empty() {
            trace::columns(&snapshot.db, &mut self.columns);
            self.range.follow(&self.columns);
            self.waterfall
                .push(&self.columns, &self.palette, self.range);
            self.hold.update(&self.columns, dt);
        }
        self.noise = trace::noise_floor(&snapshot.db);
        self.meter.update(self.receiver.level_db(&snapshot), dt);
        if let Some(snr) = self.snr() {
            self.snr_history.push(snr);
        }
        self.latest = Some(snapshot);
    }

    /// How far the channel's level stands above the band's noise.
    pub fn snr(&self) -> Option<f32> {
        Some(self.meter.level()? - self.noise?)
    }

    fn handle(&mut self, event: &Event) {
        match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => self.key(*key),
            Event::Mouse(mouse) => self.mouse(*mouse),
            _ => {}
        }
    }

    fn key(&mut self, key: KeyEvent) {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        if self.entry.is_some() {
            self.entry_key(key.code);
            return;
        }
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => self.quit = true,
            KeyCode::Tab => self.move_focus(1),
            KeyCode::BackTab => self.move_focus(-1),
            KeyCode::Char('m') => self.step_id(&ControlId::Mode, 1),
            KeyCode::Char('M') => self.step_id(&ControlId::Mode, -1),
            KeyCode::Char('g') => self.step_id(&ControlId::Family, 1),
            KeyCode::Char('G') => self.step_id(&ControlId::Family, -1),
            KeyCode::Char('c' | 'C') => {
                self.decodes.journal.clear();
                self.log_scroll = 0;
            }
            KeyCode::PageUp => self.log_scroll += LOG_PAGE,
            KeyCode::PageDown => self.log_scroll = self.log_scroll.saturating_sub(LOG_PAGE),
            KeyCode::Char(ch) if ch.is_ascii_digit() => self.entry = Some(ch.to_string()),
            KeyCode::Left => self.arrow(-1, false),
            KeyCode::Right => self.arrow(1, false),
            KeyCode::Up => self.arrow(1, true),
            KeyCode::Down => self.arrow(-1, true),
            _ => {}
        }
    }

    fn entry_key(&mut self, code: KeyCode) {
        let Some(entry) = &mut self.entry else {
            return;
        };
        match code {
            KeyCode::Char(ch) if ch.is_ascii_digit() || ".,kKmMgG".contains(ch) => entry.push(ch),
            KeyCode::Backspace => {
                entry.pop();
            }
            KeyCode::Enter => {
                let typed = freq::parse(entry);
                self.entry = None;
                match typed {
                    Some(hz) => self.tune(hz),
                    None => self.status = Some("not a frequency".to_owned()),
                }
            }
            KeyCode::Esc => self.entry = None,
            _ => {}
        }
    }

    /// Left and right pick a digit or step a control; up and down step either.
    fn arrow(&mut self, steps: i32, vertical: bool) {
        match self.focus {
            Focus::Frequency if vertical => self.step_digit(self.digit, steps),
            Focus::Frequency => {
                self.digit = self
                    .digit
                    .saturating_add_signed(steps as isize)
                    .min(freq::DIGITS - 1);
            }
            Focus::Control(index) => self.step_control(index, steps),
        }
    }

    fn move_focus(&mut self, by: isize) {
        let count = self.controls.len() + 1;
        let at = match self.focus {
            Focus::Frequency => 0,
            Focus::Control(index) => index + 1,
        };
        let next = (at as isize + by).rem_euclid(count as isize) as usize;
        self.focus = if next == 0 {
            Focus::Frequency
        } else {
            Focus::Control(next - 1)
        };
    }

    fn step_digit(&mut self, digit: usize, steps: i32) {
        self.tune(freq::step(self.receiver.frequency_hz(), digit, steps));
    }

    fn step_id(&mut self, id: &ControlId, steps: i32) {
        if let Some(index) = self.controls.iter().position(|control| control.id == *id) {
            self.step_control(index, steps);
        }
    }

    fn step_control(&mut self, index: usize, steps: i32) {
        let Some(control) = self.controls.get(index) else {
            return;
        };
        let (id, value) = (control.id.clone(), control.stepped(steps));
        if let Some(value) = value {
            let mode = self.receiver.mode().to_owned();
            let result = self.receiver.set_control(&id, value);
            if self.receiver.mode() != mode {
                self.decodes.journal.clear();
                self.log_scroll = 0;
            }
            self.report(result);
        }
    }

    fn tune(&mut self, hz: f64) {
        let result = self.receiver.tune(hz);
        self.report(result);
    }

    fn report(&mut self, result: Result<(), sdrmm_receiver::Error>) {
        self.status = result.err().map(|error| error.to_string());
        self.controls = self.receiver.controls();
        if let Focus::Control(index) = self.focus
            && index >= self.controls.len()
        {
            self.focus = Focus::Frequency;
        }
    }

    fn mouse(&mut self, mouse: MouseEvent) {
        let at = Position::new(mouse.column, mouse.row);
        let steps = match mouse.kind {
            MouseEventKind::ScrollUp => 1,
            MouseEventKind::ScrollDown => -1,
            MouseEventKind::Down(MouseButton::Left) => {
                self.click(at);
                return;
            }
            _ => return,
        };
        self.scroll(at, steps);
    }

    fn click(&mut self, at: Position) {
        if let Some(&(_, digit)) = self.hits.digits.iter().find(|(rect, _)| rect.contains(at)) {
            self.focus = Focus::Frequency;
            self.digit = digit;
        } else if let Some(&(_, index)) = self
            .hits
            .controls
            .iter()
            .find(|(rect, _)| rect.contains(at))
        {
            self.focus = Focus::Control(index);
        } else if let Some(hz) = self.hz_under(at) {
            self.tune((hz / CLICK_SNAP_HZ).round() * CLICK_SNAP_HZ);
        }
    }

    fn scroll(&mut self, at: Position, steps: i32) {
        if let Some(&(_, digit)) = self.hits.digits.iter().find(|(rect, _)| rect.contains(at)) {
            self.step_digit(digit, steps);
        } else if let Some(&(_, index)) = self
            .hits
            .controls
            .iter()
            .find(|(rect, _)| rect.contains(at))
        {
            self.step_control(index, steps);
        } else if self.hits.log.contains(at) {
            self.log_scroll = self.log_scroll.saturating_add_signed(steps as isize);
        } else if self.hits.scope.iter().any(|rect| rect.contains(at)) {
            self.step_digit(self.digit, steps);
        }
    }

    fn hz_under(&self, at: Position) -> Option<f64> {
        let snapshot = self.latest.as_ref()?;
        let scope = self.hits.scope.iter().find(|rect| rect.contains(at))?;
        let fraction = (f64::from(at.x - scope.x) + 0.5) / f64::from(scope.width.max(1));
        Some(trace::hz_at(
            snapshot.center_hz,
            f64::from(snapshot.span_hz),
            fraction,
        ))
    }
}
