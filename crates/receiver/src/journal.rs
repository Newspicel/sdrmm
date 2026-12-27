//! What the decoder says: its events as lines, its face readouts, and the picture it draws.

use std::collections::VecDeque;

use sdrmm_engine::ImageCapture;
use sdrmm_wire::{
    ChannelStatus, DecodedRecord, ServerEvent,
    present::{FieldValue, Presentation, Unit},
};
use tokio::sync::broadcast::{self, error::TryRecvError};

/// The lines a journal keeps; older ones fall off.
pub const KEPT: usize = 500;

/// One decoded event, ready to print.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// UTC wall time, `HH:MM:SS`.
    pub time: String,
    pub kind: String,
    pub text: String,
    pub fields: Vec<(String, String)>,
    /// The payload failed its integrity check.
    pub suspect: bool,
}

impl Entry {
    #[must_use]
    pub fn of(record: &DecodedRecord) -> Self {
        let view = record
            .view
            .clone()
            .unwrap_or_else(|| record.event.present());
        Self {
            time: record.at.get(11..19).unwrap_or(&record.at).to_owned(),
            kind: record.event.kind.as_str().to_owned(),
            text: headline(&view),
            fields: view
                .fields
                .iter()
                .map(|field| (field.label.clone(), value_text(&field.value)))
                .filter(|(_, value)| !value.is_empty())
                .collect(),
            suspect: view.verified == Some(false),
        }
    }
}

fn headline(view: &Presentation) -> String {
    let main = view
        .headline
        .clone()
        .unwrap_or_else(|| view.summary.clone());
    match view.text.as_deref().map(str::trim) {
        Some(text) if !text.is_empty() && text != main => format!("{main}  {text}"),
        _ => main,
    }
}

/// A picture the decoder drew, as RGBA.
#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
    pub mode: String,
    pub complete: bool,
    /// Counts pictures and redraws, so a view knows when to upload again.
    pub serial: u64,
}

impl Picture {
    fn of(capture: &ImageCapture, serial: u64) -> Option<Self> {
        let picture = &capture.picture;
        let (width, height) = (usize::from(picture.width), usize::from(picture.height));
        let pixels = width * height;
        if pixels == 0 {
            return None;
        }
        let rgba: Vec<u8> = if picture.rgb.len() >= pixels * 3 {
            picture.rgb[..pixels * 3]
                .as_chunks::<3>()
                .0
                .iter()
                .flat_map(|[r, g, b]| [*r, *g, *b, u8::MAX])
                .collect()
        } else if picture.luma.len() >= pixels {
            picture.luma[..pixels]
                .iter()
                .flat_map(|luma| [*luma, *luma, *luma, u8::MAX])
                .collect()
        } else {
            return None;
        };
        Some(Self {
            width,
            height,
            rgba,
            mode: capture.mode.clone(),
            complete: capture.complete,
            serial,
        })
    }

    /// The pixel at `x`, `y` as RGB.
    #[must_use]
    pub fn rgb(&self, x: usize, y: usize) -> [u8; 3] {
        let at = (y * self.width + x) * 4;
        self.rgba
            .get(at..at + 3)
            .map_or([0; 3], |px| [px[0], px[1], px[2]])
    }
}

/// Everything one channel's decoder said, newest last.
#[derive(Clone, Debug, Default)]
pub struct Journal {
    pub entries: VecDeque<Entry>,
    pub status: ChannelStatus,
    pub picture: Option<Picture>,
    /// Events the app fell behind on and never saw.
    pub lost: u64,
    /// Entries ever taken, so each keeps its own number: the newest is `total - 1`.
    pub total: u64,
    serial: u64,
}

impl Journal {
    fn push(&mut self, entry: Entry) {
        if self.entries.len() == KEPT {
            self.entries.pop_front();
        }
        self.entries.push_back(entry);
        self.total += 1;
    }

    /// Forgets the old decoder's words, for a new one.
    pub fn clear(&mut self) {
        *self = Self {
            serial: self.serial,
            total: self.total,
            ..Self::default()
        };
    }

    /// The face readouts as label and text: health first, then the decoder's own.
    #[must_use]
    pub fn readouts(&self) -> Vec<(String, String)> {
        let health = self.status.health;
        let mut out = Vec::new();
        if let Some(lock) = health.lock {
            out.push((
                "Lock".to_owned(),
                if lock { "yes" } else { "no" }.to_owned(),
            ));
        }
        if let Some(snr) = health.snr_db {
            out.push(("SNR".to_owned(), format!("{snr:.1} dB")));
        }
        if let Some(error) = health.freq_error_hz {
            out.push(("Offset".to_owned(), format!("{error:+.0} Hz")));
        }
        if let Some(errors) = health.errors_per_s {
            out.push(("Errors".to_owned(), format!("{errors:.1}/s")));
        }
        out.extend(
            self.status
                .readouts
                .iter()
                .map(|field| (field.label.clone(), value_text(&field.value))),
        );
        out
    }
}

/// The streams one channel's decoder speaks on, read without blocking.
pub struct Decodes {
    ds: u32,
    ch: u32,
    node: &'static str,
    decoded: broadcast::Receiver<DecodedRecord>,
    events: broadcast::Receiver<ServerEvent>,
    images: broadcast::Receiver<ImageCapture>,
    pub journal: Journal,
}

impl Decodes {
    pub(crate) fn new(engine: &sdrmm_engine::Engine, ds: u32, ch: u32, node: &'static str) -> Self {
        Self {
            ds,
            ch,
            node,
            decoded: engine.subscribe_decoded(),
            events: engine.subscribe_events(),
            images: engine.subscribe_images(),
            journal: Journal::default(),
        }
    }

    /// Takes in all that arrived; true when anything changed.
    pub fn drain(&mut self) -> bool {
        let (ds, ch, node) = (self.ds, self.ch, self.node);
        let journal = &mut self.journal;
        let mut lagged = 0;
        let mut changed = false;
        changed |= drain(&mut self.decoded, &mut lagged, |record| {
            (record.device_set == ds && record.channel == ch)
                .then(|| journal.push(Entry::of(&record)))
                .is_some()
        });
        changed |= drain(&mut self.events, &mut lagged, |event| match event {
            ServerEvent::ChannelStatus { node: told, status } if told == node => {
                journal.status = *status;
                true
            }
            ServerEvent::DecodedLost { count } => {
                journal.lost += count;
                true
            }
            _ => false,
        });
        changed |= drain(&mut self.images, &mut lagged, |capture| {
            if capture.device_set != ds || capture.channel != ch {
                return false;
            }
            journal.serial += 1;
            journal.picture = Picture::of(&capture, journal.serial).or(journal.picture.take());
            true
        });
        journal.lost += lagged;
        changed
    }
}

/// Reads `rx` dry, counting what it lagged by as lost.
fn drain<T: Clone>(
    rx: &mut broadcast::Receiver<T>,
    lost: &mut u64,
    mut take: impl FnMut(T) -> bool,
) -> bool {
    let mut changed = false;
    loop {
        match rx.try_recv() {
            Ok(item) => changed |= take(item),
            Err(TryRecvError::Lagged(count)) => {
                tracing::warn!(count, "decoder output fell behind");
                *lost += count;
                changed = true;
            }
            Err(TryRecvError::Empty | TryRecvError::Closed) => return changed,
        }
    }
}

/// A field value as text, with its unit.
#[must_use]
pub fn value_text(value: &FieldValue) -> String {
    match value {
        FieldValue::Text(text) | FieldValue::Time(text) => text.trim().to_owned(),
        FieldValue::Number {
            value,
            unit,
            digits,
        } => {
            let number = format!("{value:.*}", usize::from(*digits));
            match unit_symbol(*unit) {
                "" => number,
                "%" => format!("{number}%"),
                symbol => format!("{number} {symbol}"),
            }
        }
        FieldValue::Flag(on) => if *on { "yes" } else { "no" }.to_owned(),
        FieldValue::Position(at) => format!("{:.4}, {:.4}", at.lat, at.lon),
    }
}

const fn unit_symbol(unit: Unit) -> &'static str {
    match unit {
        Unit::None => "",
        Unit::Hz => "Hz",
        Unit::Db => "dB",
        Unit::Dbfs => "dBFS",
        Unit::Degrees => "°",
        Unit::Feet => "ft",
        Unit::Metres => "m",
        Unit::Kilometres => "km",
        Unit::Knots => "kn",
        Unit::MetresPerSecond => "m/s",
        Unit::FeetPerMinute => "ft/min",
        Unit::Celsius => "°C",
        Unit::Percent => "%",
        Unit::Hectopascal => "hPa",
        Unit::Seconds => "s",
        Unit::Baud => "Bd",
        Unit::Millimetres => "mm",
        Unit::Volts => "V",
        Unit::DbHz => "dB-Hz",
        Unit::KilometresPerHour => "km/h",
        Unit::WattsPerSquareMetre => "W/m²",
        Unit::Chips => "chips",
        Unit::Wpm => "wpm",
        Unit::Dbm => "dBm",
        Unit::Psi => "psi",
        Unit::Lux => "lx",
        Unit::Kelvin => "K",
        Unit::KilometresPerSecond => "km/s",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdrmm_wire::{ChannelHealth, present::Field};

    #[test]
    fn numbers_carry_their_unit() {
        let snr = FieldValue::Number {
            value: 12.345,
            unit: Unit::Db,
            digits: 1,
        };
        assert_eq!(value_text(&snr), "12.3 dB");
        let share = FieldValue::Number {
            value: 50.0,
            unit: Unit::Percent,
            digits: 0,
        };
        assert_eq!(value_text(&share), "50%");
    }

    #[test]
    fn readouts_lead_with_health() {
        let journal = Journal {
            status: ChannelStatus {
                health: ChannelHealth::default().lock(true).snr(9.5),
                readouts: vec![Field::new("ber", "BER", FieldValue::Text("0.1".to_owned()))],
                ..ChannelStatus::default()
            },
            ..Journal::default()
        };
        assert_eq!(
            journal.readouts(),
            [
                ("Lock".to_owned(), "yes".to_owned()),
                ("SNR".to_owned(), "9.5 dB".to_owned()),
                ("BER".to_owned(), "0.1".to_owned()),
            ]
        );
    }

    #[test]
    fn the_journal_keeps_the_newest() {
        let mut journal = Journal::default();
        for at in 0..=KEPT {
            journal.push(Entry {
                time: String::new(),
                kind: String::new(),
                text: at.to_string(),
                fields: Vec::new(),
                suspect: false,
            });
        }
        assert_eq!(journal.entries.len(), KEPT);
        assert_eq!(
            journal.entries.front().map(|entry| entry.text.as_str()),
            Some("1")
        );
    }
}
