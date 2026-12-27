//! The decoder's panel: its name and readouts, then its lines, newest on top.
//! Components take their props by value and run once, which pedantic lints misread.
#![allow(clippy::needless_pass_by_value, clippy::unused_self)]

use sdrmm_receiver::Entry;
use zgui::prelude::*;
use zgui_ui::prelude::*;

use crate::{decodes::Output, radio::Radio};

#[component]
pub fn DecoderPanel(radio: Radio, output: RwSignal<Output>) -> impl IntoView {
    let name = radio.decoder;
    let lost = move || output.get().lost;
    let total = move || output.get().total.to_string();
    view! {
        column(class = "output") {
            row(class = "output__head") {
                text(class = "output__name") {{move || name.get()}}
                row(class = "chips") {
                    for chip in move || {
        output
            .get()
            .readouts
            .into_iter()
            .map(|(label, value)| format!("{label}\u{1f}{value}"))
            .collect::<Vec<_>>()
                    }, key = |chip: &String| chip.clone() {
                        Chip(pair = chip)
                    }
                }
                box(class = "grow") {}
                text(class = "output__lost", class:hidden = move || lost() == 0) {{move || format!("{} lost", lost())}}
                text(class = "output__count") {{total}}
            }
            ScrollArea(class = "output__list") {
                column {
                    for line in move || output.get().entries, key = |line: &(u64, Entry)| line.0 {
                        Line(entry = line.1)
                    }
                }
            }
        }
    }
}

/// One readout, its name dim before its value.
#[component]
fn Chip(pair: String) -> impl IntoView {
    let (label, value) = pair.split_once('\u{1f}').map_or_else(
        || (String::new(), pair.clone()),
        |(label, value)| (label.to_owned(), value.to_owned()),
    );
    view! {
        row(class = "chip") {
            label(class = "chip__label") {{label}}
            text(class = "chip__value") {{value}}
        }
    }
}

#[component]
fn Line(entry: Entry) -> impl IntoView {
    let fields = entry
        .fields
        .iter()
        .map(|(label, value)| format!("{label} {value}"))
        .collect::<Vec<_>>()
        .join("   ");
    let suspect = entry.suspect;
    view! {
        row(class = "entry") {
            text(class = "entry__time") {{entry.time}}
            text(class = "entry__kind") {{entry.kind}}
            text(class = "entry__text", class:entry-dim = move || suspect) {{entry.text}}
            text(class = "entry__fields") {{fields}}
        }
    }
}
