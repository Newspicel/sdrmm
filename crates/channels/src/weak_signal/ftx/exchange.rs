//! Two-way FT8 and FT4 contacts: the standard reply to a decode, and what completes one.

use jiff::{SignedDuration, Timestamp};
use sdrmm_decoder::encoder::{EncoderError, Exchange, Heard};
use sdrmm_wire::{RadioContact, geo::grid_lat_lon};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    super::model::{WsjtMessage, station},
    encoder::{FtxEncoderSettings, FtxMessage, FtxSlot, TxMode, normalised},
    message::{is_grid4, pack, pack28},
};

const MAX_OPEN: usize = 64;
/// How long a contact may rest before a new call or report starts it afresh.
const RESTS: SignedDuration = SignedDuration::from_mins(10);
const REPORT_DB: (f32, f32) = (-30.0, 30.0);
const RR73: &str = "RR73";

#[derive(Debug, PartialEq)]
enum To {
    Everyone,
    Station(String),
}

#[derive(Debug, PartialEq)]
enum Said {
    Call(Option<String>),
    Report(i32),
    RogerReport(i32),
    Rrr,
    Rr73,
    Bye,
}

/// A standard message taken apart.
#[derive(Debug, PartialEq)]
struct Line {
    to: To,
    from: String,
    said: Said,
}

fn is_grid(word: &str) -> bool {
    word != RR73 && is_grid4(word)
}

fn call(word: &str) -> Option<String> {
    station(word)
        .filter(|call| {
            *call != RR73
                && call.bytes().any(|byte| byte.is_ascii_digit())
                && call.bytes().any(|byte| byte.is_ascii_alphabetic())
        })
        .map(str::to_owned)
}

fn report(word: &str) -> Option<i32> {
    word.starts_with(['+', '-'])
        .then(|| word.parse().ok())
        .flatten()
}

fn said(word: &str) -> Option<Said> {
    Some(match word {
        "RRR" => Said::Rrr,
        RR73 => Said::Rr73,
        "73" => Said::Bye,
        grid if is_grid(grid) => Said::Call(Some(grid.to_owned())),
        word => match word.strip_prefix('R') {
            Some(roger) => Said::RogerReport(report(roger)?),
            None => Said::Report(report(word)?),
        },
    })
}

/// The caller of a CQ, whatever it is looking for, and its grid.
fn general_call(words: &[&str]) -> Option<Line> {
    let (grid, words) = match words {
        [rest @ .., grid] if is_grid(grid) => (Some((*grid).to_owned()), rest),
        rest => (None, rest),
    };
    Some(Line {
        to: To::Everyone,
        from: call(words.last()?)?,
        said: Said::Call(grid),
    })
}

/// `text` as a standard message; None for contests, `DXpeditions`, a roger with a grid, free
/// text and a hash nobody resolved.
fn read(text: &str) -> Option<Line> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let (to, from, said) = match words.as_slice() {
        ["CQ" | "QRZ" | "DE", rest @ ..] => return general_call(rest),
        [to, from] => (to, from, Said::Call(None)),
        [to, from, word] => (to, from, said(word)?),
        _ => return None,
    };
    Some(Line {
        to: To::Station(call(to)?),
        from: call(from)?,
        said,
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Way {
    Heard,
    Sent,
}

/// A contact from its first call or report until it is logged.
struct Open {
    grid: Option<String>,
    started_at: String,
    touched_at: Timestamp,
    freq_hz: f64,
    sent: Option<i32>,
    received: Option<i32>,
    done: bool,
}

impl Open {
    fn active(&self, now: Timestamp) -> bool {
        !self.done && now.duration_since(self.touched_at) <= RESTS
    }
}

fn written(report: i32) -> String {
    format!("{report:+03}")
}

pub(super) struct FtxExchange {
    mode: &'static TxMode,
    my_call: String,
    my_grid: String,
    /// Oldest first.
    open: Vec<(String, Open)>,
}

impl FtxExchange {
    pub(super) const fn new(mode: &'static TxMode) -> Self {
        Self {
            mode,
            my_call: String::new(),
            my_grid: String::new(),
            open: Vec::new(),
        }
    }

    fn refused(&self, reason: impl Into<String>) -> EncoderError {
        EncoderError::message(self.mode.base.type_id, reason)
    }

    fn entry(&mut self, call: &str) -> Option<&mut Open> {
        self.open
            .iter_mut()
            .find(|(held, _)| held == call)
            .map(|(_, open)| open)
    }

    /// The contact with `call`, started afresh unless one is active.
    fn begin(&mut self, call: &str, started_at: &str, now: Timestamp) -> Option<&mut Open> {
        if !self.entry(call).is_some_and(|open| open.active(now)) {
            let known = self.entry(call).and_then(|open| open.grid.take());
            self.open.retain(|(held, _)| held != call);
            if self.open.len() >= MAX_OPEN {
                self.open.remove(0);
            }
            let fresh = Open {
                grid: known,
                started_at: started_at.to_owned(),
                touched_at: now,
                freq_hz: 0.0,
                sent: None,
                received: None,
                done: false,
            };
            self.open.push((call.to_owned(), fresh));
        }
        self.entry(call)
    }

    fn period_ms(&self) -> f64 {
        self.mode.period_s() * 1_000.0
    }

    /// The periods opposite the one that began at `slot`, the next one when that is unknown.
    fn opposite(&self, slot: Option<&str>) -> FtxSlot {
        let Some(began) = slot.and_then(|slot| slot.parse::<Timestamp>().ok()) else {
            return FtxSlot::Next;
        };
        let index = (began.as_millisecond() as f64 / self.period_ms()).round() as i64;
        if index.rem_euclid(2) == 0 {
            FtxSlot::Odd
        } else {
            FtxSlot::Even
        }
    }

    /// The first call to `dx`. A call of ours too long for 28 bits goes without the grid, so
    /// the other side reads it in full.
    fn opening(&self, dx: &str) -> Result<String, EncoderError> {
        let grid = &self.my_grid;
        if !grid.is_empty() && grid_lat_lon(grid).is_none() {
            return Err(self.refused(format!("`{grid}` is not a grid")));
        }
        let me = &self.my_call;
        Ok(match grid.get(..4) {
            Some(square) if pack28(me).is_some() => format!("{dx} {me} {square}"),
            _ => format!("{dx} {me}"),
        })
    }

    /// What answers `line`, None once nothing is left to say, and whether it opens a contact.
    fn reply(&self, line: &Line, snr_db: f32) -> Result<Option<(String, bool)>, EncoderError> {
        let (dx, me) = (&line.from, &self.my_call);
        let to_me = matches!(&line.to, To::Station(to) if to == me);
        if !to_me {
            return Ok(Some((self.opening(dx)?, true)));
        }
        let snr = written(snr_db.round().clamp(REPORT_DB.0, REPORT_DB.1) as i32);
        let text = match line.said {
            Said::Call(_) => format!("{dx} {me} {snr}"),
            Said::Report(_) => format!("{dx} {me} R{snr}"),
            Said::RogerReport(_) => format!("{dx} {me} {RR73}"),
            Said::Rrr | Said::Rr73 => format!("{dx} {me} 73"),
            Said::Bye => return Ok(None),
        };
        Ok(Some((text, false)))
    }

    /// Whether `text` packs as a message of its own kind rather than as free text.
    fn structured(text: &str) -> bool {
        pack(text).is_some_and(|bits| bits & 7 != 0)
    }

    fn call_opened(&mut self, line: Line, heard: &Heard<'_>) {
        let Ok(now) = heard.at.parse::<Timestamp>() else {
            return;
        };
        if self.entry(&line.from).is_some_and(|open| open.active(now)) {
            return;
        }
        if let Some(open) = self.begin(&line.from, heard.at, now) {
            open.freq_hz = heard.freq_hz;
            if let Said::Call(Some(grid)) = line.said {
                open.grid = Some(grid);
            }
        }
    }

    /// Follows one line between us and `dx`, and gives the contact it completed.
    fn follow(
        &mut self,
        (dx, said): (&str, Said),
        way: Way,
        at: &str,
        freq_hz: Option<f64>,
    ) -> Option<RadioContact> {
        let now: Timestamp = at.parse().ok()?;
        let open = match said {
            Said::Call(_) | Said::Report(_) => self.begin(dx, at, now)?,
            _ => self.entry(dx)?,
        };
        if open.done {
            return None;
        }
        open.touched_at = now;
        open.freq_hz = freq_hz.unwrap_or(open.freq_hz);
        match (said, way) {
            (Said::Call(grid), Way::Heard) => open.grid = grid.or_else(|| open.grid.take()),
            (Said::Call(_), Way::Sent) => {}
            (Said::Report(report) | Said::RogerReport(report), Way::Heard) => {
                open.received = Some(report);
            }
            (Said::Report(report) | Said::RogerReport(report), Way::Sent) => {
                open.sent = Some(report);
            }
            (Said::Rrr | Said::Rr73 | Said::Bye, _) => return self.complete(dx, at),
        }
        None
    }

    fn complete(&mut self, dx: &str, at: &str) -> Option<RadioContact> {
        let my_grid = Some(self.my_grid.clone()).filter(|grid| grid_lat_lon(grid).is_some());
        let my_callsign = self.my_call.clone();
        let (mode, submode) = self.mode.adif;
        let open = self.entry(dx)?;
        let (sent, received) = (open.sent?, open.received?);
        open.done = true;
        Some(RadioContact {
            callsign: dx.to_owned(),
            grid: open.grid.clone(),
            mode: mode.to_owned(),
            submode: submode.map(str::to_owned),
            freq_hz: open.freq_hz,
            started_at: open.started_at.clone(),
            ended_at: at.to_owned(),
            report_sent: Some(written(sent)),
            report_received: Some(written(received)),
            my_callsign,
            my_grid,
        })
    }
}

impl Exchange for FtxExchange {
    fn set(&mut self, settings: &Value) -> Result<(), EncoderError> {
        let settings = match settings {
            Value::Null => FtxEncoderSettings::default(),
            settings => FtxEncoderSettings::deserialize(settings).map_err(|error| {
                EncoderError::settings(self.mode.base.type_id, error.to_string())
            })?,
        };
        let entered = |text: Option<String>| text.unwrap_or_default().trim().to_ascii_uppercase();
        let my_call = entered(settings.my_call);
        if my_call != self.my_call {
            self.open.clear();
            self.my_call = my_call;
        }
        self.my_grid = entered(settings.my_grid);
        Ok(())
    }

    fn answer(&mut self, heard: &Heard<'_>) -> Result<Option<Value>, EncoderError> {
        if self.my_call.is_empty() {
            return Err(self.refused("set My call"));
        }
        let decoded = heard
            .event
            .payload::<WsjtMessage>()
            .and_then(|message| Some((read(&message.text)?, message)));
        let Some((line, message)) = decoded else {
            return Err(self.refused("no standard reply"));
        };
        if line.from == self.my_call {
            return Err(self.refused("that is your own call"));
        }
        let Some((text, opens)) = self.reply(&line, message.snr_db)? else {
            return Ok(None);
        };
        if !Self::structured(&text) {
            return Err(self.refused("both calls do not fit one message"));
        }
        if opens {
            self.call_opened(line, heard);
        }
        let slot = self.opposite(message.slot.as_deref());
        Ok(Some(json!({ "text": text, "slot": slot })))
    }

    fn heard(&mut self, heard: &Heard<'_>) -> Option<RadioContact> {
        let line = read(&heard.event.payload::<WsjtMessage>()?.text)?;
        let to_me = matches!(&line.to, To::Station(to) if *to == self.my_call);
        if !to_me || line.from == self.my_call {
            return None;
        }
        self.follow(
            (&line.from, line.said),
            Way::Heard,
            heard.at,
            Some(heard.freq_hz),
        )
    }

    fn sent(&mut self, message: &Value, at: &str) -> Option<RadioContact> {
        let line = read(&normalised(&FtxMessage::deserialize(message).ok()?.text))?;
        let To::Station(dx) = line.to else {
            return None;
        };
        if line.from != self.my_call || dx == self.my_call {
            return None;
        }
        self.follow((&dx, line.said), Way::Sent, at, None)
    }
}

#[cfg(test)]
mod tests;
