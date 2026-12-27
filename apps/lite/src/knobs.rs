//! The sidebar: the radio, then each control under its heading, its name small above it.
//! Components take their props by value and run once, which pedantic lints misread.
#![allow(clippy::needless_pass_by_value, clippy::unused_self)]

use sdrmm_receiver::{Control, ControlId, Kind};
use serde_json::Value;
use zgui::prelude::*;
use zgui_ui::prelude::*;

use crate::radio::Radio;

/// The heading a control sits under.
const fn section(id: &ControlId) -> &'static str {
    match id {
        ControlId::Family | ControlId::Mode | ControlId::Setting(_) => "DECODER",
        ControlId::Squelch | ControlId::Volume => "AUDIO",
        ControlId::Gain(_) | ControlId::SampleRate => "RADIO",
    }
}

#[component]
pub fn Sidebar(radio: Radio) -> impl IntoView {
    let label = radio.label.clone();
    view! {
        column(class = "side") {
            row(class = "brand") {
                text(class = "brand__name") {"sdrmm"}
                text(class = "brand__lite") {"lite"}
            }
            row(class = "radio") {
                box(class = "radio__dot") {}
                label(class = "radio__name") {{label}}
            }
            Section(radio = radio.clone(), title = section(&ControlId::Mode))
            Section(radio = radio.clone(), title = section(&ControlId::Volume))
            Section(radio = radio, title = section(&ControlId::SampleRate))
        }
    }
}

#[component]
fn Section(radio: Radio, title: &'static str) -> impl IntoView {
    let controls = radio.controls;
    view! {
        column(class = "section") {
            label(class = "section__title") {{title}}
            for control in move || {
        controls
            .get()
            .into_iter()
            .filter(|control| section(&control.id) == title)
            .collect::<Vec<_>>()
            }, key = control_key {
                Knob(radio = radio.clone(), control = control)
            }
        }
    }
}

/// Keeps a widget across value changes and rebuilds it when its shape changes.
fn control_key(control: &Control) -> String {
    let shape = match &control.kind {
        Kind::Choice { options, .. } => format!("choice{}", options.len()),
        Kind::Number { .. } => "number".to_owned(),
        Kind::Level { min, max, .. } => format!("level{min}:{max}"),
    };
    format!("{:?}|{}|{shape}", control.id, control.label)
}

/// One control, its name small above it.
#[component]
fn Knob(radio: Radio, control: Control) -> impl IntoView {
    let label = control.label.clone();
    let widget = match &control.kind {
        Kind::Choice { .. } => AnyView::new(view! { Dropdown(radio = radio, control = control) }),
        Kind::Number { .. } => {
            AnyView::new(view! { NumberField(radio = radio, control = control) })
        }
        Kind::Level { .. } => AnyView::new(view! { LevelSlider(radio = radio, control = control) }),
    };
    view! {
        column(class = "knob") {
            label(class = "knob__name") {{label}}
            {widget}
        }
    }
}

#[component]
fn Dropdown(radio: Radio, control: Control) -> impl IntoView {
    let Control {
        id,
        kind: Kind::Choice { options, .. },
        ..
    } = control
    else {
        return AnyView::new(view! { label {""} });
    };
    let read = {
        let (radio, id) = (radio.clone(), id.clone());
        Signal::derive_local(move || match radio.control(&id).map(|now| now.kind) {
            Some(Kind::Choice {
                selected: Some(at), ..
            }) => at.to_string(),
            _ => String::new(),
        })
    };
    let values: Vec<Value> = options.iter().map(|option| option.value.clone()).collect();
    let write = move |index: String| {
        if let Some(value) = index.parse::<usize>().ok().and_then(|at| values.get(at)) {
            radio.set(&id, value.clone());
        }
    };
    let items = RwSignal::new_local(
        options
            .iter()
            .enumerate()
            .map(|(at, option)| (at.to_string(), option.label.clone()))
            .collect::<Vec<_>>(),
    );
    AnyView::new(view! {
        Select(value = Binding::controlled(read, write)) {
            SelectTrigger(class = "knob__select") {SelectValue(placeholder = "-")}
            SelectContent {
                for item in move || items.get(), key = |item: &(String, String)| item.0.clone() {
                    SelectItem(value = item.0.clone()) {{item.1}}
                }
            }
        }
    })
}

#[component]
fn NumberField(radio: Radio, control: Control) -> impl IntoView {
    let Control {
        id,
        kind:
            Kind::Number {
                value,
                min,
                max,
                scale,
                unit,
                ..
            },
        ..
    } = control
    else {
        return AnyView::new(view! { label {""} });
    };
    let typed = RwSignal::new_local(value.map_or_else(String::new, |value| trimmed(value / scale)));
    let commit = move |text: String| {
        let Some(value) = text.trim().parse::<f64>().ok().map(|shown| shown * scale) else {
            return;
        };
        let inside = min.is_none_or(|min| value >= min) && max.is_none_or(|max| value <= max);
        if inside {
            radio.set(&id, Value::from(value));
        }
    };
    AnyView::new(view! {
        row(class = "knob__number") {
            Input(value = typed, on_change = UnsyncCallback::new(commit), class = "knob__input")
            label(class = "knob__unit") {{unit}}
        }
    })
}

#[component]
fn LevelSlider(radio: Radio, control: Control) -> impl IntoView {
    let Control {
        id,
        label,
        kind: Kind::Level { min, max, .. },
    } = control
    else {
        return AnyView::new(view! { label {""} });
    };
    let read = {
        let (radio, id) = (radio.clone(), id.clone());
        Signal::derive_local(move || match radio.control(&id).map(|now| now.kind) {
            Some(Kind::Level { value, .. }) => f64::from(value),
            _ => f64::from(min),
        })
    };
    let shown = {
        let (radio, id) = (radio.clone(), id.clone());
        move || {
            radio
                .control(&id)
                .map_or_else(String::new, |now| now.text())
        }
    };
    let write = move |value: f64| radio.set(&id, Value::from(value));
    let step = f64::from(max - min) / 100.0;
    AnyView::new(view! {
        row(class = "knob__level") {
            Slider(
                value = Binding::controlled(read, write),
                min = f64::from(min),
                max = f64::from(max),
                step = step,
                label = label,
                class = "knob__slider"
            )
            text(class = "knob__readout") {{shown}}
        }
    })
}

fn trimmed(number: f64) -> String {
    let text = format!("{number:.3}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}
