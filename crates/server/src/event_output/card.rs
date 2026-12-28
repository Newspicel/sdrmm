//! One event as a card: a quoted block for chats that take HTML, an embed for Discord.

use sdrmm_wire::{
    DecodedRecord,
    present::{Field, FieldValue, Presentation, trimmed, value_text},
    units::hertz,
};
use serde_json::{Value, json};

use super::{bounded_message, escape_html, headline};

const BLUE: u32 = 0x3b_82_f6;
const RED: u32 = 0xef_44_44;
const GREY: u32 = 0x6b_72_80;

const SEPARATOR: &str = " · ";
const FREQUENCY: &str = "Frequency";
const MAX_TITLE: usize = 256;
const MAX_FIELD_NAME: usize = 256;
const MAX_FIELD_VALUE: usize = 1_024;
const MAX_FIELDS: usize = 25;
/// Discord counts at most 6,000 characters over a whole embed; the rest is left for the footer.
const MAX_EMBED: usize = 5_900;
/// Longer values take a row of their own rather than a third of one.
const INLINE_VALUE: usize = 40;

/// What a card says, whichever service shows it.
pub(super) struct Card<'a> {
    record: &'a DecodedRecord,
    view: &'a Presentation,
    title: String,
    text: Option<String>,
}

impl<'a> Card<'a> {
    pub(super) fn of(record: &'a DecodedRecord, view: &'a Presentation) -> Self {
        Self {
            record,
            view,
            title: headline(record, view),
            text: trimmed(view.text.as_deref()),
        }
    }

    /// The summary without what the title and the text already say.
    fn facts(&self) -> Option<String> {
        let mut rest = self.view.summary.trim();
        if let Some(text) = &self.text {
            rest = match rest.strip_suffix(text.as_str()) {
                Some("") => "",
                Some(head) => head.strip_suffix(SEPARATOR).unwrap_or(rest),
                None => rest,
            };
        }
        if let Some((first, tail)) = rest.split_once(SEPARATOR)
            && self.titled(first)
        {
            rest = tail;
        }
        let station = self
            .view
            .entity
            .as_deref()
            .filter(|station| !self.view.summary.contains(station));
        let parts: Vec<&str> = station
            .into_iter()
            .chain([rest])
            .filter(|part| !part.is_empty())
            .collect();
        trimmed(Some(&parts.join(SEPARATOR)))
    }

    fn titled(&self, value: &str) -> bool {
        self.title
            .strip_prefix(value)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
    }

    pub(super) fn html(&self) -> String {
        let mut lines = vec![format!("<strong>{}</strong>", html_text(&self.title))];
        lines.extend(self.text.as_deref().map(html_text));
        lines.extend(self.facts().as_deref().map(html_text));
        if let Some(error) = &self.view.audio_error {
            lines.push(format!("Audio: {}", html_text(error)));
        }
        lines.push(format!(
            "<sub>{}{SEPARATOR}{}</sub>",
            hertz(self.record.freq_hz),
            html_text(&clock(&self.record.at))
        ));
        format!("<blockquote>{}</blockquote>", lines.join("<br/>"))
    }

    pub(super) fn embed(&self) -> Value {
        let fields = self.fields();
        let title = clipped(&markdown_text(&self.title), MAX_TITLE);
        let text = self
            .text
            .clone()
            .or_else(|| fields.is_empty().then(|| self.facts()).flatten())
            .map(|text| markdown_text(&bounded_message(text)));
        let room = MAX_EMBED
            .saturating_sub(length(&title))
            .saturating_sub(text.as_deref().map_or(0, length));
        let closing = self.closing_rows(&fields);
        let kept = keep_rows(fields, closing, room);
        let mut embed = json!({
            "title": title,
            "color": self.colour(),
            "fields": kept.rows.iter().map(Row::encoded).collect::<Vec<_>>(),
        });
        if let Some(text) = text {
            embed["description"] = json!(text);
        }
        if let Ok(at) = self.record.at.parse::<jiff::Timestamp>() {
            embed["timestamp"] = json!(at.strftime("%Y-%m-%dT%H:%M:%SZ").to_string());
        }
        if kept.dropped > 0 {
            embed["footer"] = json!({ "text": format!("Fields left out: {}", kept.dropped) });
        }
        embed
    }

    /// The decoder's own fields, less those the card shows elsewhere.
    fn fields(&self) -> Vec<Row> {
        self.view
            .fields
            .iter()
            .filter(|field| !self.shown(field))
            .map(|field| (field.label.as_str(), value_text(&field.value)))
            .filter(|(_, value)| !value.is_empty())
            .map(|(label, value)| Row::of(label, &value))
            .collect()
    }

    fn closing_rows(&self, fields: &[Row]) -> Vec<Row> {
        let mut rows = Vec::new();
        if !fields.iter().any(|row| row.name == FREQUENCY) {
            rows.push(Row::of(FREQUENCY, &hertz(self.record.freq_hz)));
        }
        rows.extend(self.view.audio_error.as_deref().map(|error| Row {
            inline: false,
            ..Row::of("Audio", error)
        }));
        rows
    }

    fn shown(&self, field: &Field) -> bool {
        match &field.value {
            FieldValue::Time(_) => true,
            FieldValue::Text(value) => {
                let value = value.trim();
                self.titled(value)
                    || self.text.as_deref() == Some(value)
                    || self.view.audio_error.as_deref().map(str::trim) == Some(value)
            }
            _ => false,
        }
    }

    fn colour(&self) -> u32 {
        let voice = self.view.voice.unwrap_or_default();
        if voice.emergency == Some(true) {
            RED
        } else if voice.encrypted == Some(true) {
            GREY
        } else {
            BLUE
        }
    }
}

struct Row {
    name: String,
    value: String,
    inline: bool,
}

impl Row {
    fn of(name: &str, value: &str) -> Self {
        Self {
            name: clipped(&markdown_text(name), MAX_FIELD_NAME),
            value: clipped(&markdown_text(value), MAX_FIELD_VALUE),
            inline: length(value) <= INLINE_VALUE,
        }
    }

    fn length(&self) -> usize {
        length(&self.name) + length(&self.value)
    }

    fn encoded(&self) -> Value {
        json!({ "name": self.name, "value": self.value, "inline": self.inline })
    }
}

struct Kept {
    rows: Vec<Row>,
    dropped: usize,
}

/// The fields Discord has room for, then the closing rows, which always stay.
fn keep_rows(fields: Vec<Row>, closing: Vec<Row>, room: usize) -> Kept {
    let total = fields.len();
    let mut left = room.saturating_sub(closing.iter().map(Row::length).sum());
    let mut rows = Vec::new();
    for field in fields.into_iter().take(MAX_FIELDS - closing.len()) {
        let Some(after) = left.checked_sub(field.length()) else {
            break;
        };
        left = after;
        rows.push(field);
    }
    let dropped = total - rows.len();
    rows.extend(closing);
    Kept { rows, dropped }
}

fn length(text: &str) -> usize {
    text.chars().count()
}

fn clipped(text: &str, most: usize) -> String {
    if length(text) <= most {
        return text.to_owned();
    }
    let kept: String = text.chars().take(most.saturating_sub(1)).collect();
    format!("{}…", kept.trim_end_matches('\\'))
}

fn html_text(text: &str) -> String {
    escape_html(&bounded_message(text.to_owned())).replace('\n', "<br/>")
}

/// Text off the air shown as it was sent, never read as Discord formatting or a link.
fn markdown_text(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if "\\*_~`|[]<>#".contains(character) {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

fn clock(at: &str) -> String {
    at.parse::<jiff::Timestamp>().map_or_else(
        |_| at.to_owned(),
        |at| at.strftime("%H:%M:%S UTC").to_string(),
    )
}
