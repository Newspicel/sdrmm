//! The spectrum over the waterfall, sharing one frequency axis, and the decoder's picture.

use ratatui::{
    Frame,
    buffer::Buffer,
    layout::{Constraint, Layout, Rect},
    style::{Color, Style},
};
use sdrmm_receiver::{Picture, trace};

use crate::{
    app::App,
    theme::{self, GRID, HELD, LABEL, PASSBAND, TUNED},
};

const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
/// The columns left of each plot for its dB scale.
const GUTTER: u16 = 6;
/// Columns each frequency label gets.
const TICK_WIDTH: u16 = 14;
/// dB between grid lines.
const GRID_DB: f32 = 10.0;

/// Which columns the channel covers and which one it is tuned to.
#[derive(Clone, Copy, Default)]
pub struct Marks {
    tuned: Option<u16>,
    band: Option<(u16, u16)>,
}

impl Marks {
    fn of(app: &App) -> Self {
        let (Some(snapshot), width) = (&app.latest, app.columns.len() as f64) else {
            return Self::default();
        };
        let span = f64::from(snapshot.span_hz);
        let place = |hz: f64| trace::fraction_of(snapshot.center_hz, span, hz) * width;
        let at = app.receiver.frequency_hz();
        let tuned = Some(place(at)).filter(|x| (0.0..width).contains(x));
        Self {
            tuned: tuned.map(|x| x as u16),
            band: app.receiver.band().map(|band| {
                let clamp = |hz: f64| place(hz).clamp(0.0, width) as u16;
                (clamp(at + band.low_hz), clamp(at + band.high_hz))
            }),
        }
    }

    fn in_band(&self, x: u16) -> bool {
        self.band
            .is_some_and(|(low, high)| (low..=high).contains(&x))
    }
}

pub fn draw(frame: &mut Frame, app: &mut App, area: Rect) {
    let [upper, lower] =
        Layout::vertical([Constraint::Percentage(42), Constraint::Percentage(58)]).areas(area);
    let (lower, picture) = split_picture(app, lower);
    let spectrum = theme::panel("Spectrum");
    let fall = theme::panel("Waterfall");
    let (upper_inner, lower_inner) = (spectrum.inner(upper), fall.inner(lower));
    frame.render_widget(spectrum, upper);
    frame.render_widget(fall, lower);
    let plot = |inner: Rect, axis: u16| Rect {
        x: inner.x + GUTTER,
        width: inner.width.saturating_sub(GUTTER),
        height: inner.height.saturating_sub(axis),
        ..inner
    };
    let (trace_plot, fall_plot) = (plot(upper_inner, 1), plot(lower_inner, 0));
    app.fit(
        usize::from(trace_plot.width.min(fall_plot.width)),
        usize::from(fall_plot.height),
    );
    app.hits.scope = vec![trace_plot, fall_plot];
    let marks = Marks::of(app);
    let buf = frame.buffer_mut();
    draw_spectrum(buf, app, marks, trace_plot);
    db_axis(
        buf,
        app,
        Rect {
            x: upper_inner.x,
            width: GUTTER,
            ..trace_plot
        },
    );
    freq_axis(
        buf,
        app,
        Rect {
            y: trace_plot.bottom(),
            height: 1,
            ..trace_plot
        },
    );
    draw_fall(buf, app, marks, fall_plot);
    legend(
        buf,
        app,
        Rect {
            x: lower_inner.x,
            width: GUTTER,
            ..fall_plot
        },
    );
    if let (Some(area), Some(shown)) = (picture, &app.decodes.journal.picture) {
        let block = theme::panel(format!("Picture  {}", shown.mode));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        draw_picture(frame.buffer_mut(), shown, inner);
    }
}

/// Gives the decoder's picture the right of the waterfall, as wide as its shape asks.
fn split_picture(app: &App, area: Rect) -> (Rect, Option<Rect>) {
    let Some(picture) = &app.decodes.journal.picture else {
        return (area, None);
    };
    let rows = f64::from(area.height.saturating_sub(2)) * 2.0;
    let wide = rows * picture.width as f64 / picture.height.max(1) as f64;
    let width = (wide as u16 + 2).clamp(12, area.width / 2);
    let [fall, shown] =
        Layout::horizontal([Constraint::Min(10), Constraint::Length(width)]).areas(area);
    (fall, Some(shown))
}

fn level_of(app: &App, db: f32) -> f32 {
    let range = app.range;
    ((db - range.floor) / (range.ceiling - range.floor)).clamp(0.0, 1.0)
}

/// Bars an eighth of a cell fine, filled in waterfall colours, the peak hold above them.
fn draw_spectrum(buf: &mut Buffer, app: &App, marks: Marks, area: Rect) {
    let range = app.range;
    let rows = f32::from(area.height.max(1));
    let row_of = |db: f32| (level_of(app, db) * rows) as u16;
    let grid_rows: Vec<u16> = grid_levels(app).map(row_of).collect();
    let floor_row = app.noise.map(row_of);
    let held = app.hold.held();
    for (x, db) in (0..area.width).zip(&app.columns) {
        let filled = if db.is_nan() {
            0
        } else {
            (level_of(app, *db) * rows * 8.0) as u16
        };
        let held_row = held
            .get(usize::from(x))
            .filter(|db| db.is_finite())
            .map(|db| row_of(*db));
        for row in 0..area.height {
            let Some(cell) = buf.cell_mut((area.x + x, area.bottom() - 1 - row)) else {
                continue;
            };
            if marks.in_band(x) {
                cell.set_bg(PASSBAND);
            }
            let symbol = match filled.saturating_sub(row * 8) {
                0 => ' ',
                part @ 1..=7 => BARS[usize::from(part) - 1],
                _ => '█',
            };
            if symbol != ' ' {
                let lift = (0.3 + 0.7 * (f32::from(row) + 0.5) / rows).min(1.0);
                let level = range.floor + lift * (range.ceiling - range.floor);
                cell.set_char(symbol).set_fg(rgb(app.palette.color(
                    level,
                    range.floor,
                    range.ceiling,
                )));
            } else if marks.tuned == Some(x) {
                cell.set_char('│').set_fg(TUNED);
            } else if held_row == Some(row) {
                cell.set_char('▔').set_fg(HELD);
            } else if floor_row == Some(row) {
                cell.set_char('┄').set_fg(LABEL);
            } else if grid_rows.contains(&row) {
                cell.set_char('·').set_fg(GRID);
            }
        }
    }
}

fn grid_levels(app: &App) -> impl Iterator<Item = f32> {
    let range = app.range;
    let first = (range.floor / GRID_DB).ceil() as i32;
    let last = (range.ceiling / GRID_DB).floor() as i32;
    (first..=last).map(|step| step as f32 * GRID_DB)
}

fn db_axis(buf: &mut Buffer, app: &App, area: Rect) {
    let rows = f32::from(area.height.max(1));
    let mut last_row = None;
    for db in grid_levels(app).filter(|db| (*db as i32) % 20 == 0) {
        let row = (level_of(app, db) * rows) as u16;
        if row >= area.height || last_row.is_some_and(|last: u16| last.abs_diff(row) < 2) {
            continue;
        }
        last_row = Some(row);
        let text = format!("{db:>4.0} ");
        buf.set_string(
            area.x,
            area.bottom() - 1 - row,
            text,
            Style::new().fg(LABEL),
        );
    }
}

fn freq_axis(buf: &mut Buffer, app: &App, area: Rect) {
    let Some(snapshot) = &app.latest else {
        return;
    };
    let span = f64::from(snapshot.span_hz);
    let ticks = usize::from((area.width / TICK_WIDTH).max(2));
    for tick in 0..ticks {
        let fraction = tick as f64 / (ticks - 1) as f64;
        let mhz = trace::hz_at(snapshot.center_hz, span, fraction) / 1e6;
        let text = format!("{mhz:.3}");
        let width = text.len() as u16;
        let x = (fraction * f64::from(area.width)) as u16;
        let x = x
            .saturating_sub(width / 2)
            .min(area.width.saturating_sub(width));
        buf.set_string(area.x + x, area.y, text, Style::new().fg(LABEL));
    }
}

/// The waterfall, two rows a cell: the upper half is the foreground of a half block.
fn draw_fall(buf: &mut Buffer, app: &App, marks: Marks, area: Rect) {
    let fall = &app.waterfall;
    let width = fall.width();
    let [newer, older] = fall.runs();
    let pixel = |row: usize, x: usize| {
        let at = (row * width + x) * 4;
        let run = if at < newer.len() {
            &newer[at..]
        } else {
            older.get(at - newer.len()..).unwrap_or(&[])
        };
        run.get(..3)
            .map_or(Color::Black, |px| Color::Rgb(px[0], px[1], px[2]))
    };
    for y in 0..area.height {
        for x in 0..area.width.min(width as u16) {
            let Some(cell) = buf.cell_mut((area.x + x, area.y + y)) else {
                continue;
            };
            let (top, column) = (usize::from(y) * 2, usize::from(x));
            let fg = if marks.tuned == Some(x) {
                TUNED
            } else {
                pixel(top, column)
            };
            cell.set_char('▀').set_fg(fg).set_bg(pixel(top + 1, column));
        }
    }
}

/// The colour scale beside the waterfall, ceiling on top.
fn legend(buf: &mut Buffer, app: &App, area: Rect) {
    let range = app.range;
    let rows = f32::from(area.height.max(1));
    for y in 0..area.height {
        let level = range.ceiling - (f32::from(y) + 0.5) / rows * (range.ceiling - range.floor);
        if let Some(cell) = buf.cell_mut((area.x + GUTTER - 2, area.y + y)) {
            cell.set_char('█')
                .set_fg(rgb(app.palette.color(level, range.floor, range.ceiling)));
        }
    }
    let label = Style::new().fg(LABEL);
    buf.set_string(area.x, area.y, format!("{:>4.0}", range.ceiling), label);
    if area.height > 1 {
        buf.set_string(
            area.x,
            area.bottom() - 1,
            format!("{:>4.0}", range.floor),
            label,
        );
    }
}

/// The picture scaled to fit, two pixels a cell.
fn draw_picture(buf: &mut Buffer, picture: &Picture, area: Rect) {
    let (cells, rows) = (usize::from(area.width), usize::from(area.height) * 2);
    if cells == 0 || rows == 0 {
        return;
    }
    let scale = (picture.width as f64 / cells as f64).max(picture.height as f64 / rows as f64);
    let sample = |x: usize, y: usize| {
        let (px, py) = ((x as f64 * scale) as usize, (y as f64 * scale) as usize);
        (px < picture.width && py < picture.height).then(|| {
            let [r, g, b] = picture.rgb(px, py);
            Color::Rgb(r, g, b)
        })
    };
    for y in 0..area.height {
        for x in 0..area.width {
            let row = usize::from(y) * 2;
            let (Some(top), bottom) =
                (sample(usize::from(x), row), sample(usize::from(x), row + 1))
            else {
                continue;
            };
            if let Some(cell) = buf.cell_mut((area.x + x, area.y + y)) {
                cell.set_char('▀')
                    .set_fg(top)
                    .set_bg(bottom.unwrap_or(Color::Reset));
            }
        }
    }
}

const fn rgb(px: [u8; 4]) -> Color {
    Color::Rgb(px[0], px[1], px[2])
}
