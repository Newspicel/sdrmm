//! The spectrum over the waterfall on one frequency axis, and the decoder's picture beside them.
//! Components take their props by value and run once, which pedantic lints misread.
#![allow(clippy::needless_pass_by_value, clippy::unused_self)]

use std::{cell::Cell, rc::Rc};

use sdrmm_receiver::trace;
use zgui::canvas::zgui_color::Color;
use zgui::canvas::{Brush, ShapeBuilder};
use zgui::elements::kurbo::{self, Shape as _};
use zgui::prelude::*;
use zgui::surface::SurfaceHandle;

use crate::{decodes::Output, radio::Radio, scope::Frame, tuning::notches_of};

/// Where a click lands: the nearest kilohertz.
const CLICK_SNAP_HZ: f64 = 1_000.0;
/// dB between grid lines, and between labels.
const GRID_DB: f32 = 10.0;
const LABEL_DB: f32 = 20.0;
const LABELS: usize = 5;

const TRACE: Color = Color::srgb(0.25, 0.86, 0.95, 1.0);
const TRACE_TOP: Color = Color::srgb(0.13, 0.78, 0.86, 0.42);
const TRACE_BOTTOM: Color = Color::srgb(0.13, 0.78, 0.86, 0.02);
const HELD: Color = Color::srgb(0.75, 0.78, 0.86, 0.45);
const NOISE: Color = Color::srgb(1.0, 0.77, 0.25, 0.55);
const GRID: Color = Color::srgb(1.0, 1.0, 1.0, 0.05);
const PASSBAND: Color = Color::srgb(0.13, 0.78, 0.86, 0.10);
const TUNED: Color = Color::srgb(1.0, 0.32, 0.32, 0.9);

#[component]
pub fn View(
    radio: Radio,
    frame: RwSignal<Option<Frame>>,
    fall: SurfaceHandle,
    picture: SurfaceHandle,
    output: RwSignal<Output>,
) -> impl IntoView {
    let pictures = radio.pictures;
    let title = move || {
        output
            .get()
            .picture
            .map_or_else(String::new, |(width, height, mode)| {
                format!("{mode}  {width}×{height}")
            })
    };
    view! {
        row(class = "view") {
            Scope(radio = radio, frame = frame, surface = fall)
            column(class = "picture", class:hidden = move || !pictures.get()) {
                label(class = "panel__title") {"PICTURE"}
                box(class = "picture__frame") {
                    {zgui::elements::surface().class("picture__image").source(&picture).into_view()}
                }
                label(class = "picture__mode") {{title}}
            }
        }
    }
}

#[component]
fn Scope(radio: Radio, frame: RwSignal<Option<Frame>>, surface: SurfaceHandle) -> impl IntoView {
    let scale = Rc::new(Cell::new(1.0_f32));
    let dragging = RwSignal::new_local(false);
    let notches = Rc::new(Cell::new(0.0_f32));
    let tune_at = {
        let (radio, scale) = (radio.clone(), Rc::clone(&scale));
        move |x: f32, bounds: Option<zgui::geom::Rect<zgui::geom::DevicePx, zgui::geom::Device>>| {
            let (Some(bounds), Some(now)) = (bounds, frame.get_untracked()) else {
                return;
            };
            let width = bounds.size.width.0.max(1.0);
            let fraction = f64::from((x * scale.get() - bounds.origin.x.0) / width);
            let hz = trace::hz_at(now.center_hz, now.span_hz, fraction.clamp(0.0, 1.0));
            radio.tune((hz / CLICK_SNAP_HZ).round() * CLICK_SNAP_HZ);
        }
    };
    let down = {
        let tune_at = tune_at.clone();
        move |ev: &mut EventCx<'_, events::PointerDown>| {
            dragging.set(true);
            ev.capture_pointer();
            tune_at(ev.position.x.0, ev.bounds());
        }
    };
    let moved = move |ev: &mut EventCx<'_, events::PointerMove>| {
        if dragging.get_untracked() {
            tune_at(ev.position.x.0, ev.bounds());
        }
    };
    let up = move |ev: &mut EventCx<'_, events::PointerUp>| {
        dragging.set(false);
        ev.release_pointer();
    };
    let wheel = {
        let radio = radio.clone();
        move |ev: &mut EventCx<'_, events::Wheel>| {
            let steps = notches_of(ev.delta, &notches);
            if steps != 0 {
                radio.step_digit(radio.digit.get_untracked(), steps);
            }
        }
    };
    let tuned_left = {
        let frequency = radio.frequency;
        move || {
            let now = frame.get()?;
            let fraction = trace::fraction_of(now.center_hz, now.span_hz, frequency.get());
            (0.0..=1.0)
                .contains(&fraction)
                .then(|| format!("{:.3}%", fraction * 100.0))
        }
    };
    let spectrum = spectrum_canvas(radio, frame, scale);
    view! {
        column(
            class = "scope",
            on:pointer_down = down,
            on:pointer_move = moved,
            on:pointer_up = up,
            on:wheel = wheel
        ) {
            column(class = "spectrum-wrap") {
                {spectrum}
                DbLabels(frame = frame)
            }
            Ticks(frame = frame)
            box(class = "fall") {
                {zgui::elements::surface().class("fall__image").source(&surface).into_view()}
                box(class = "tuned", style:left = tuned_left) {}
            }
        }
    }
}

/// Frequency labels along the top of the waterfall.
#[component]
fn Ticks(frame: RwSignal<Option<Frame>>) -> impl IntoView {
    const TICKS: usize = 9;
    view! {
        box(class = "ticks") {
            for tick in || 1..TICKS, key = |tick: &usize| *tick {
                text(
                    class = "tick",
                    style:left = move || Some(format!("{:.3}%", tick as f64 * 100.0 / TICKS as f64))
                ) {{move || {
                    let now = frame.get()?;
                    let hz = trace::hz_at(now.center_hz, now.span_hz, tick as f64 / TICKS as f64);
                    Some(format!("{:.3}", hz / 1e6))
                }}}
            }
        }
    }
}

/// dB labels at the left of the spectrum, every 20 dB.
#[component]
fn DbLabels(frame: RwSignal<Option<Frame>>) -> impl IntoView {
    let label = move |slot: usize| {
        let now = frame.get()?;
        let db = ((now.floor / LABEL_DB).ceil() + slot as f32) * LABEL_DB;
        let fraction = (db - now.floor) / (now.ceiling - now.floor).max(1.0);
        (fraction < 0.97).then_some((db, fraction))
    };
    view! {
        box(class = "db-labels") {
            for slot in || 0..LABELS, key = |slot: &usize| *slot {
                text(
                    class = "db",
                    class:hidden = move || label(slot).is_none(),
                    style:top = move || label(slot).map(|(_, fraction)| format!("{:.2}%", (1.0 - fraction) * 100.0))
                ) {{move || label(slot).map_or_else(String::new, |(db, _)| format!("{db:.0}"))}}
            }
        }
    }
}

fn spectrum_canvas(
    radio: Radio,
    frame: RwSignal<Option<Frame>>,
    scale: Rc<Cell<f32>>,
) -> impl IntoView {
    zgui::elements::canvas()
        .class("spectrum")
        .draw(move |cx| {
            scale.set(cx.scale);
            let (width, height) = (f64::from(cx.size.width.0), f64::from(cx.size.height.0));
            let Some(now) = frame.get() else {
                return;
            };
            if width <= 0.0 || now.columns.is_empty() {
                return;
            }
            let plot = Plot {
                now: &now,
                width,
                height,
            };
            for path in plot.grid() {
                cx.scene.push(
                    ShapeBuilder::new(path)
                        .stroke(Brush::Solid(GRID), 1.0)
                        .build(),
                );
            }
            let at = radio.frequency.get();
            if let Some((low, high)) = radio.band.get() {
                let band = kurbo::Rect::new(plot.x_of(at + low), 0.0, plot.x_of(at + high), height);
                cx.scene.push(
                    ShapeBuilder::new(band.to_path(0.1))
                        .fill(Brush::Solid(PASSBAND))
                        .build(),
                );
            }
            let outline = plot.line(&now.columns);
            let fade = Brush::Linear {
                start: kurbo::Point::new(0.0, 0.0),
                end: kurbo::Point::new(0.0, height),
                stops: vec![(0.0, TRACE_TOP), (1.0, TRACE_BOTTOM)],
                repeating: false,
            };
            cx.scene
                .push(ShapeBuilder::new(plot.under(&outline)).fill(fade).build());
            cx.scene.push(
                ShapeBuilder::new(plot.line(&now.held))
                    .stroke(Brush::Solid(HELD), 1.0)
                    .build(),
            );
            if let Some(noise) = now.noise {
                cx.scene.push(
                    ShapeBuilder::new(plot.dashes(noise))
                        .stroke(Brush::Solid(NOISE), 1.0)
                        .build(),
                );
            }
            cx.scene.push(
                ShapeBuilder::new(outline)
                    .stroke(Brush::Solid(TRACE), 1.2)
                    .build(),
            );
            let x = plot.x_of(at);
            let line = kurbo::Line::new((x, 0.0), (x, height));
            cx.scene.push(
                ShapeBuilder::new(line.to_path(0.1))
                    .stroke(Brush::Solid(TUNED), 1.0)
                    .build(),
            );
        })
        .into_view()
}

/// One spectrum laid out on a canvas.
struct Plot<'a> {
    now: &'a Frame,
    width: f64,
    height: f64,
}

impl Plot<'_> {
    const DASH: f64 = 6.0;
    const GAP: f64 = 4.0;

    fn x_of(&self, hz: f64) -> f64 {
        trace::fraction_of(self.now.center_hz, self.now.span_hz, hz) * self.width
    }

    fn y_of(&self, db: f32) -> f64 {
        let span = f64::from((self.now.ceiling - self.now.floor).max(1.0));
        let level = if db.is_finite() {
            f64::from(db - self.now.floor) / span
        } else {
            0.0
        };
        self.height * (1.0 - level.clamp(0.0, 1.0))
    }

    fn line(&self, levels: &[f32]) -> kurbo::BezPath {
        let step = self.width / levels.len().max(1) as f64;
        let mut path = kurbo::BezPath::new();
        for (index, db) in levels.iter().enumerate() {
            let point = (index as f64 * step, self.y_of(*db));
            if index == 0 {
                path.move_to(point);
            } else {
                path.line_to(point);
            }
        }
        path
    }

    fn under(&self, outline: &kurbo::BezPath) -> kurbo::BezPath {
        let mut area = outline.clone();
        area.line_to((self.width, self.height));
        area.line_to((0.0, self.height));
        area.close_path();
        area
    }

    fn dashes(&self, db: f32) -> kurbo::BezPath {
        let y = self.y_of(db);
        let mut path = kurbo::BezPath::new();
        let mut x = 0.0;
        while x < self.width {
            path.move_to((x, y));
            path.line_to(((x + Self::DASH).min(self.width), y));
            x += Self::DASH + Self::GAP;
        }
        path
    }

    fn grid(&self) -> impl Iterator<Item = kurbo::BezPath> + '_ {
        let first = (self.now.floor / GRID_DB).ceil() as i32;
        let last = (self.now.ceiling / GRID_DB).floor() as i32;
        (first..=last).map(move |step| {
            let y = self.y_of(step as f32 * GRID_DB);
            kurbo::Line::new((0.0, y), (self.width, y)).to_path(0.1)
        })
    }
}
