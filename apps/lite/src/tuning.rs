//! The frequency in large digits and the signal meter beside it.
//! Components take their props by value and run once, which pedantic lints misread.
#![allow(clippy::needless_pass_by_value, clippy::unused_self)]

use std::{cell::Cell, rc::Rc};

use sdrmm_receiver::freq;
use zgui::canvas::zgui_color::Color;
use zgui::canvas::{Brush, ShapeBuilder};
use zgui::elements::kurbo::{self, Shape as _};
use zgui::prelude::*;
use zgui::vocab::ScrollDelta;

use crate::{radio::Radio, scope::Frame};

/// Trackpad travel that counts as one wheel notch.
const PIXELS_PER_STEP: f32 = 24.0;
/// The meter's scale, in dBFS.
const SCALE_DB: (f32, f32) = (-120.0, 0.0);
const SNR_TOP_DB: f32 = 60.0;
const TRACK: Color = Color::srgb(0.11, 0.13, 0.18, 1.0);
const GOOD: Color = Color::srgb(0.27, 0.84, 0.47, 1.0);
const WARN: Color = Color::srgb(1.0, 0.69, 0.22, 1.0);
const HOT: Color = Color::srgb(1.0, 0.34, 0.34, 1.0);
const PIP: Color = Color::srgb(0.95, 0.96, 0.98, 1.0);
const SPARK: Color = Color::srgb(0.13, 0.78, 0.86, 1.0);
const SPARK_FILL: Color = Color::srgb(0.13, 0.78, 0.86, 0.18);

#[component]
pub fn Frequency(radio: Radio) -> impl IntoView {
    let digit = radio.digit;
    view! {
        row(class = "freq") {
            for index in || 0..freq::DIGITS, key = |index: &usize| *index {
                Digit(radio = radio.clone(), index = index)
            }
            label(class = "freq__unit") {"Hz"}
            label(class = "freq__step") {{move || format!("step {}", freq::readable(freq::place(digit.get())))}}
        }
    }
}

/// One digit of the frequency: the wheel steps it, a click picks it for the waterfall wheel.
#[component]
fn Digit(radio: Radio, index: usize) -> impl IntoView {
    let frequency = radio.frequency;
    let digit = radio.digit;
    let grouped = index > 0 && (freq::DIGITS - index).is_multiple_of(3);
    let notches = Rc::new(Cell::new(0.0_f32));
    let wheel = move |ev: &mut EventCx<'_, events::Wheel>| {
        let steps = notches_of(ev.delta, &notches);
        if steps != 0 {
            radio.step_digit(index, steps);
        }
    };
    view! {
        text(
            class = "digit",
            class:digit-group = move || grouped,
            class:digit-lead = move || leading(frequency.get(), index),
            class:digit-picked = move || digit.get() == index,
            on:wheel = wheel,
            on:click = move |_| digit.set(index)
        ) {{move || freq::digits(frequency.get())[index].to_string()}}
    }
}

fn leading(hz: f64, index: usize) -> bool {
    let digits = freq::digits(hz);
    digits[..=index].iter().all(|digit| *digit == 0) && index + 1 < freq::DIGITS
}

/// Wheel notches up are positive; trackpad pixels gather until they make a notch.
pub fn notches_of(delta: ScrollDelta, gathered: &Cell<f32>) -> i32 {
    match delta {
        ScrollDelta::Lines { y, .. } => -y.signum() as i32,
        ScrollDelta::Pixels(size) => {
            let total = gathered.get() - size.height.0;
            let steps = (total / PIXELS_PER_STEP).trunc();
            gathered.set(total - steps * PIXELS_PER_STEP);
            steps as i32
        }
        _ => 0,
    }
}

#[component]
pub fn Meter(frame: RwSignal<Option<Frame>>) -> impl IntoView {
    let number =
        |value: Option<f32>| value.map_or_else(|| "---".to_owned(), |db| format!("{db:.1}"));
    let level = move || number(frame.get().and_then(|now| now.level));
    let snr = move || number(frame.get().and_then(|now| now.snr_db()));
    let floor = move || number(frame.get().and_then(|now| now.noise));
    view! {
        row(class = "meter") {
            column(class = "meter__rows") {
                row(class = "meter__row") {
                    label(class = "meter__name") {"Level"}
                    {level_bar(frame)}
                    text(class = "meter__value") {{level}}
                    label(class = "meter__unit") {"dBFS"}
                }
                row(class = "meter__row") {
                    label(class = "meter__name") {"SNR"}
                    {sparkline(frame)}
                    text(class = "meter__value") {{snr}}
                    label(class = "meter__unit") {"dB"}
                }
            }
            column(class = "meter__floor") {
                label(class = "meter__name") {"Floor"}
                row(class = "meter__row") {
                    text(class = "meter__value") {{floor}}
                    label(class = "meter__unit") {"dBFS"}
                }
            }
        }
    }
}

fn fraction(db: f32) -> f64 {
    f64::from(((db - SCALE_DB.0) / (SCALE_DB.1 - SCALE_DB.0)).clamp(0.0, 1.0))
}

/// Green to red along its length, filled to the level, the held peak marked.
fn level_bar(frame: RwSignal<Option<Frame>>) -> impl IntoView {
    zgui::elements::canvas()
        .class("meter__bar")
        .draw(move |cx| {
            let (width, height) = (f64::from(cx.size.width.0), f64::from(cx.size.height.0));
            let track = kurbo::RoundedRect::new(0.0, 0.0, width, height, height / 2.0);
            cx.scene.push(
                ShapeBuilder::new(track.to_path(0.1))
                    .fill(Brush::Solid(TRACK))
                    .build(),
            );
            let Some(now) = frame.get() else {
                return;
            };
            if let Some(level) = now.level {
                let fill = kurbo::RoundedRect::new(
                    0.0,
                    0.0,
                    fraction(level) * width,
                    height,
                    height / 2.0,
                );
                let ramp = Brush::Linear {
                    start: kurbo::Point::new(0.0, 0.0),
                    end: kurbo::Point::new(width, 0.0),
                    stops: vec![(0.0, GOOD), (0.6, GOOD), (0.8, WARN), (1.0, HOT)],
                    repeating: false,
                };
                cx.scene
                    .push(ShapeBuilder::new(fill.to_path(0.1)).fill(ramp).build());
            }
            if let Some(peak) = now.peak {
                let x = fraction(peak) * width;
                let pip = kurbo::Line::new((x, 0.0), (x, height));
                cx.scene.push(
                    ShapeBuilder::new(pip.to_path(0.1))
                        .stroke(Brush::Solid(PIP), 2.0)
                        .build(),
                );
            }
        })
        .into_view()
}

/// The SNR of the last seconds as a filled line.
fn sparkline(frame: RwSignal<Option<Frame>>) -> impl IntoView {
    zgui::elements::canvas()
        .class("meter__spark")
        .draw(move |cx| {
            let (width, height) = (f64::from(cx.size.width.0), f64::from(cx.size.height.0));
            let Some(now) = frame.get() else {
                return;
            };
            if now.snr.len() < 2 {
                return;
            }
            let step = width / (now.snr.len() - 1) as f64;
            let y_of = |db: f32| height * (1.0 - f64::from((db / SNR_TOP_DB).clamp(0.0, 1.0)));
            let mut line = kurbo::BezPath::new();
            for (index, db) in now.snr.iter().enumerate() {
                let point = (index as f64 * step, y_of(*db));
                if index == 0 {
                    line.move_to(point);
                } else {
                    line.line_to(point);
                }
            }
            let mut area = line.clone();
            area.line_to((width, height));
            area.line_to((0.0, height));
            area.close_path();
            cx.scene.push(
                ShapeBuilder::new(area)
                    .fill(Brush::Solid(SPARK_FILL))
                    .build(),
            );
            cx.scene.push(
                ShapeBuilder::new(line)
                    .stroke(Brush::Solid(SPARK), 1.2)
                    .build(),
            );
        })
        .into_view()
}
