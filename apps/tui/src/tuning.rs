//! The frequency in large digits, and the signal meter beside it.

use ratatui::{
    Frame,
    buffer::Buffer,
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
};
use sdrmm_receiver::freq;

use crate::{
    app::{App, Focus},
    theme::{self, ACCENT, DIM, LABEL, LIT, VALUE},
};

const GLYPHS: [[&str; 3]; 10] = [
    ["█▀█", "█ █", "▀▀▀"],
    ["▄█ ", " █ ", "▀▀▀"],
    ["▀▀█", "█▀▀", "▀▀▀"],
    ["▀▀█", " ▀█", "▀▀▀"],
    ["█ █", "▀▀█", "  ▀"],
    ["█▀▀", "▀▀█", "▀▀▀"],
    ["█▀▀", "█▀█", "▀▀▀"],
    ["▀▀█", "  █", "  ▀"],
    ["█▀█", "█▀█", "▀▀▀"],
    ["█▀█", "▀▀█", "▀▀▀"],
];
const GLYPH_WIDTH: u16 = 3;
/// Always shown from here on, so 7 MHz still reads as 7.000.000.
const FIRST_SHOWN: usize = freq::DIGITS - 7;
const METER_MAX: u16 = 46;
const METER_MIN: u16 = 28;
/// The meter's label column and readout column around its bar.
const METER_LABEL: u16 = 6;
const METER_READOUT: u16 = 14;
const STEP_LABEL: u16 = 18;
const EIGHTHS: [char; 8] = ['▏', '▎', '▍', '▌', '▋', '▊', '▉', '█'];
/// The meter's scale, in dBFS.
const SCALE_DB: (f32, f32) = (-120.0, 0.0);
const SNR_TOP_DB: f32 = 60.0;
/// Braille dots of each half of a cell, bottom up.
const LEFT: [u32; 4] = [0x40, 0x04, 0x02, 0x01];
const RIGHT: [u32; 4] = [0x80, 0x20, 0x10, 0x08];

pub fn draw(frame: &mut Frame, app: &mut App, area: Rect) {
    let block = theme::panel("Frequency");
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let wanted = digits_width(app.receiver.frequency_hz()) + STEP_LABEL;
    let meter_width = inner.width.saturating_sub(wanted).min(METER_MAX);
    let meter_width = if meter_width < METER_MIN {
        0
    } else {
        meter_width
    };
    let [digits, meter] =
        Layout::horizontal([Constraint::Min(10), Constraint::Length(meter_width)]).areas(inner);
    let buf = frame.buffer_mut();
    app.hits.digits.clear();
    if let Some(entry) = &app.entry {
        let text = format!("› {entry}_");
        buf.set_string(
            digits.x + 1,
            digits.y + 1,
            text,
            Style::new().fg(ACCENT).bold(),
        );
    } else {
        draw_digits(buf, app, digits);
    }
    if meter_width > 0 {
        draw_meter(buf, app, meter);
    }
}

/// The first digit shown: the leading one, but never later than the megahertz.
fn first_shown(digits: &[u8; freq::DIGITS]) -> usize {
    digits
        .iter()
        .position(|digit| *digit != 0)
        .unwrap_or(freq::DIGITS - 1)
        .min(FIRST_SHOWN)
}

fn digits_width(hz: f64) -> u16 {
    let shown = (freq::DIGITS - first_shown(&freq::digits(hz))) as u16;
    shown * (GLYPH_WIDTH + 1) + (shown - 1) / 3 * 2 + 1
}

fn draw_digits(buf: &mut Buffer, app: &mut App, area: Rect) {
    let digits = freq::digits(app.receiver.frequency_hz());
    let lead = digits
        .iter()
        .position(|digit| *digit != 0)
        .unwrap_or(freq::DIGITS - 1);
    let first = lead.min(FIRST_SHOWN);
    let mut x = area.x + 1;
    for (index, digit) in digits.iter().enumerate().skip(first) {
        if index > first && (freq::DIGITS - index).is_multiple_of(3) {
            buf.set_string(x, area.y + 2, "▀", Style::new().fg(LABEL));
            x += 2;
        }
        if x + GLYPH_WIDTH > area.right() {
            break;
        }
        let style = digit_style(app, index);
        for (row, line) in GLYPHS[usize::from(*digit)].iter().enumerate() {
            buf.set_string(x, area.y + row as u16, line, style);
        }
        app.hits
            .digits
            .push((Rect::new(x, area.y, GLYPH_WIDTH, 3), index));
        x += GLYPH_WIDTH + 1;
    }
    let label = format!(" Hz   step {}", freq::readable(freq::place(app.digit)));
    if x + label.len() as u16 <= area.right() {
        buf.set_string(x, area.y + 2, label, Style::new().fg(LABEL));
    }
}

fn digit_style(app: &App, index: usize) -> Style {
    if app.digit != index {
        return Style::new().fg(VALUE);
    }
    let style = Style::new().fg(LIT);
    if app.focus == Focus::Frequency {
        style
    } else {
        style.add_modifier(Modifier::DIM)
    }
}

fn draw_meter(buf: &mut Buffer, app: &App, area: Rect) {
    let rows = [area.y, area.y + 1, area.y + 2];
    let x = area.x;
    let bar_x = x + METER_LABEL;
    let cells = area.width.saturating_sub(METER_LABEL + METER_READOUT);
    let readout_x = bar_x + cells + 1;
    let label = Style::new().fg(LABEL);
    let value = Style::new().fg(VALUE);
    buf.set_string(x, rows[0], "Level", label);
    let fraction = |db: f32| ((db - SCALE_DB.0) / (SCALE_DB.1 - SCALE_DB.0)).clamp(0.0, 1.0);
    let level = app.meter.level();
    let bar = Bar {
        x: bar_x,
        y: rows[0],
        cells,
    };
    level_bar(
        buf,
        bar,
        level.map(fraction),
        app.meter.peak().map(fraction),
    );
    buf.set_string(readout_x, rows[0], db_text(level, "dBFS"), value);
    buf.set_string(x, rows[1], "SNR", label);
    sparkline(
        buf,
        Bar {
            x: bar_x,
            y: rows[1],
            cells,
        },
        app,
    );
    buf.set_string(readout_x, rows[1], db_text(app.snr(), "dB"), value);
    buf.set_string(x, rows[2], "Floor", label);
    buf.set_string(bar_x, rows[2], db_text(app.noise, "dBFS"), value);
}

fn db_text(db: Option<f32>, unit: &str) -> String {
    db.map_or_else(|| format!("--- {unit}"), |db| format!("{db:.1} {unit}"))
}

/// Where a one-row bar sits.
#[derive(Clone, Copy)]
struct Bar {
    x: u16,
    y: u16,
    cells: u16,
}

/// A bar an eighth of a cell fine, green to red along its length, with the held peak marked.
fn level_bar(buf: &mut Buffer, bar: Bar, fraction: Option<f32>, peak: Option<f32>) {
    let Bar { x, y, cells } = bar;
    let eighths = (fraction.unwrap_or(0.0) * f32::from(cells) * 8.0) as u16;
    let peak_cell =
        peak.map(|peak| ((peak * f32::from(cells)) as u16).min(cells.saturating_sub(1)));
    for cell in 0..cells {
        let color = theme::heat(f32::from(cell) / f32::from(cells));
        let symbol = match eighths.saturating_sub(cell * 8) {
            0 if peak_cell == Some(cell) => '│',
            0 => '─',
            part @ 1..=7 => EIGHTHS[usize::from(part) - 1],
            _ => '█',
        };
        let fg = if symbol == '─' { DIM } else { color };
        if let Some(target) = buf.cell_mut((x + cell, y)) {
            target.set_char(symbol).set_fg(fg);
        }
    }
}

/// The SNR history as braille, two readings a cell.
fn sparkline(buf: &mut Buffer, bar: Bar, app: &App) {
    let Bar { x, y, cells } = bar;
    let readings: Vec<f32> = app.snr_history.iter().collect();
    let wanted = usize::from(cells) * 2;
    let skip = readings.len().saturating_sub(wanted);
    let pad = wanted.saturating_sub(readings.len());
    let height = |db: f32| ((db / SNR_TOP_DB).clamp(0.0, 1.0) * 4.0).round() as usize;
    let dots = |bits: &[u32; 4], db: Option<&f32>| {
        db.map_or(0, |db| bits.iter().take(height(*db)).sum::<u32>())
    };
    for cell in 0..cells {
        let at = usize::from(cell) * 2;
        let pick = |offset: usize| {
            (at + offset)
                .checked_sub(pad)
                .and_then(|i| readings.get(skip + i))
        };
        let code = 0x2800 + dots(&LEFT, pick(0)) + dots(&RIGHT, pick(1));
        let symbol = char::from_u32(code).unwrap_or(' ');
        if let Some(target) = buf.cell_mut((x + cell, y)) {
            target.set_char(symbol).set_fg(ACCENT);
        }
    }
}
