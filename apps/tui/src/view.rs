use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::Style,
    text::{Line, Span},
};
use sdrmm_receiver::{Control, ControlId, Kind};

use crate::{
    app::{App, Focus},
    log, scope,
    theme::{self, ACCENT, DIM, FAULT, GOOD, LABEL, VALUE},
    tuning,
};

const RAIL: u16 = 34;
const TUNING: u16 = 5;
const LOG: u16 = 9;
const LEVEL_CELLS: usize = 8;

/// Rows the spectrum and waterfall keep before the decoder panel gets any.
const SCOPE_MIN: u16 = 14;
const LOG_MIN: u16 = 3;

pub fn draw(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    let spare = area.height.saturating_sub(TUNING + 2 + SCOPE_MIN);
    let log_rows = if spare < LOG_MIN { 0 } else { spare.min(LOG) };
    let [header, tune, middle, decoder, keys] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(TUNING),
        Constraint::Min(4),
        Constraint::Length(log_rows),
        Constraint::Length(1),
    ])
    .areas(area);
    let [rail, scope_area] =
        Layout::horizontal([Constraint::Length(RAIL), Constraint::Min(30)]).areas(middle);
    draw_header(frame, app, header);
    tuning::draw(frame, app, tune);
    draw_rail(frame, app, rail);
    scope::draw(frame, app, scope_area);
    log::draw(frame, app, decoder);
    draw_keys(frame, app, keys);
}

fn draw_header(frame: &mut Frame, app: &App, area: Rect) {
    let live = app.status.is_none() && app.latest.is_some();
    let mut left = vec![
        Span::styled(
            " sdrmm ",
            Style::new()
                .fg(ratatui::style::Color::Black)
                .bg(ACCENT)
                .bold(),
        ),
        Span::raw("  "),
        Span::styled(
            app.receiver.device().label.clone(),
            Style::new().fg(VALUE).bold(),
        ),
        Span::raw("  "),
        if live {
            Span::styled(
                " ● RX ",
                Style::new()
                    .fg(ratatui::style::Color::Black)
                    .bg(GOOD)
                    .bold(),
            )
        } else {
            Span::styled(" ○ RX ", Style::new().fg(LABEL).bg(DIM))
        },
    ];
    if let Some(snapshot) = &app.latest {
        left.push(Span::styled(
            format!(
                "   center {:.3} MHz   span {:.3} MHz",
                snapshot.center_hz / 1e6,
                f64::from(snapshot.span_hz) / 1e6
            ),
            Style::new().fg(LABEL),
        ));
    }
    frame.render_widget(Line::from(left), area);
    let fault = app.status.clone().or_else(|| app.receiver.speaker_fault());
    if let Some(fault) = fault {
        frame.render_widget(
            Line::from(Span::styled(format!("{fault} "), Style::new().fg(FAULT))).right_aligned(),
            area,
        );
    }
}

/// Which heading a control sits under.
const fn section(id: &ControlId) -> &'static str {
    match id {
        ControlId::Family | ControlId::Mode | ControlId::Setting(_) => "Decoder",
        ControlId::Squelch | ControlId::Volume => "Audio",
        ControlId::Gain(_) | ControlId::SampleRate => "Radio",
    }
}

fn draw_rail(frame: &mut Frame, app: &mut App, area: Rect) {
    let block = theme::panel("Settings");
    let inner = block.inner(area);
    frame.render_widget(block, area);
    app.hits.controls.clear();
    let mut order: Vec<usize> = (0..app.controls.len()).collect();
    order.sort_by_key(|index| match section(&app.controls[*index].id) {
        "Decoder" => 0,
        "Audio" => 1,
        _ => 2,
    });
    let mut y = inner.y;
    let mut heading = "";
    for index in order {
        let control = &app.controls[index];
        let this = section(&control.id);
        if this != heading {
            if y > inner.y {
                y += 1;
            }
            if y >= inner.bottom() {
                break;
            }
            heading = this;
            let rule = format!(
                "{this} {}",
                "─".repeat(usize::from(inner.width).saturating_sub(this.len() + 1))
            );
            frame
                .buffer_mut()
                .set_string(inner.x, y, rule, Style::new().fg(DIM));
            y += 1;
        }
        if y >= inner.bottom() {
            break;
        }
        let row = Rect::new(inner.x, y, inner.width, 1);
        let focused = app.focus == Focus::Control(index);
        frame.render_widget(control_line(control, focused, inner.width), row);
        app.hits.controls.push((row, index));
        y += 1;
    }
}

fn control_line(control: &Control, focused: bool, width: u16) -> Line<'static> {
    let marker = if focused {
        Span::styled("▌", Style::new().fg(ACCENT))
    } else {
        Span::raw(" ")
    };
    let label = format!("{} ", control.label);
    let value_style = if focused {
        Style::new()
            .fg(ratatui::style::Color::Black)
            .bg(ACCENT)
            .bold()
    } else {
        Style::new().fg(VALUE)
    };
    let room = usize::from(width).saturating_sub(label.chars().count() + 2);
    let mut spans = vec![marker, Span::styled(label, Style::new().fg(LABEL))];
    if let Kind::Level {
        value,
        min,
        max,
        text,
    } = &control.kind
    {
        let filled =
            (((value - min) / (max - min)).clamp(0.0, 1.0) * LEVEL_CELLS as f32).round() as usize;
        let text = clip(text, room.saturating_sub(LEVEL_CELLS + 1));
        let pad = room.saturating_sub(LEVEL_CELLS + 1 + text.chars().count());
        spans.push(Span::raw(" ".repeat(pad)));
        spans.push(Span::styled("■".repeat(filled), Style::new().fg(ACCENT)));
        spans.push(Span::styled(
            "■".repeat(LEVEL_CELLS - filled),
            Style::new().fg(DIM),
        ));
        spans.push(Span::raw(" "));
        spans.push(Span::styled(text, value_style));
    } else {
        let text = clip(&control.text(), room);
        spans.push(Span::raw(
            " ".repeat(room.saturating_sub(text.chars().count())),
        ));
        spans.push(Span::styled(text, value_style));
    }
    Line::from(spans)
}

fn clip(text: &str, room: usize) -> String {
    if text.chars().count() <= room {
        return text.to_owned();
    }
    let kept: String = text.chars().take(room.saturating_sub(1)).collect();
    format!("{kept}…")
}

fn draw_keys(frame: &mut Frame, app: &App, area: Rect) {
    let keys: &[(&str, &str)] = if app.entry.is_some() {
        &[("Enter", "tune"), ("Esc", "cancel")]
    } else {
        &[
            ("Q", "quit"),
            ("Tab", "focus"),
            ("←→", "change"),
            ("↑↓", "tune"),
            ("0-9", "frequency"),
            ("G", "group"),
            ("M", "decoder"),
            ("PgUp", "log"),
            ("C", "clear"),
        ]
    };
    let mut spans = vec![Span::raw(" ")];
    let mut used = 1;
    for (key, what) in keys {
        let width = key.chars().count() + what.chars().count() + 6;
        if used + width > usize::from(area.width) {
            break;
        }
        used += width;
        spans.push(Span::styled(format!("[{key}]"), Style::new().fg(ACCENT)));
        spans.push(Span::styled(format!(" {what}   "), Style::new().fg(LABEL)));
    }
    frame.render_widget(Line::from(spans).centered(), area);
}
