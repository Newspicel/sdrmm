//! The window: the sidebar, the frequency and meter, the spectrum and waterfall, and the
//! decoder's panel.
//! Components take their props by value and run once, which pedantic lints misread.
#![allow(clippy::needless_pass_by_value, clippy::unused_self)]

use std::time::Duration;

use sdrmm_receiver::Receiver;
use zgui::prelude::*;
use zgui::reactive::RenderEffect;
use zgui::surface::{SurfaceConfig, SurfaceHandle};
use zgui_ui_tokens::prelude::*;

use crate::{
    decodes::{self, Output},
    knobs::SidebarProps,
    output::DecoderPanelProps,
    plot::ViewProps,
    radio::{Links, Radio},
    scope,
    tuning::{FrequencyProps, MeterProps},
};

const FAULT_POLL: Duration = Duration::from_secs(1);

#[component]
pub fn Lite(receiver: Option<Receiver>) -> impl IntoView {
    let Some(receiver) = receiver else {
        return AnyView::new(view! { label(class = "fault") {"no radio"} });
    };
    let (radio, links) = Radio::new(receiver);
    let frame = RwSignal::new(None::<scope::Frame>);
    let output = RwSignal::new(Output::default());
    let fall = SurfaceHandle::new(SurfaceConfig::default());
    let picture = SurfaceHandle::new(SurfaceConfig::default());
    start_workers(&radio, links, (&fall, &picture), (frame, output));
    watch_faults(radio.clone());
    let fault = {
        let fault = radio.fault;
        move || fault.get().unwrap_or_default()
    };
    AnyView::new(view! {
        ThemeProvider(scheme = ColorScheme::Dark) {
        row(class = "lite") {
            Sidebar(radio = radio.clone())
            column(class = "main") {
                row(class = "bar") {
                    Frequency(radio = radio.clone())
                    box(class = "grow") {}
                    Meter(frame = frame)
                }
                View(radio = radio.clone(), frame = frame, fall = fall, picture = picture, output = output)
                DecoderPanel(radio = radio.clone(), output = output)
                row(class = "status") {
                    text(class = "fault") {{fault}}
                }
            }
        }
        }
    })
}

/// The threads behind the view: one meters the spectrum and paints the waterfall, one reads
/// the decoder.
fn start_workers(
    radio: &Radio,
    links: Links,
    (fall, picture): (&SurfaceHandle, &SurfaceHandle),
    (frame, output): (RwSignal<Option<scope::Frame>>, RwSignal<Output>),
) {
    let started = radio
        .spectrum()
        .map_err(|error| error.to_string())
        .and_then(|spectrum| {
            scope::start(spectrum, links.tuning, fall, frame).map_err(|error| error.to_string())
        })
        .and_then(|()| {
            decodes::start(radio.decodes(), links.cleared, picture, output)
                .map_err(|error| error.to_string())
        });
    if let Err(fault) = started {
        radio.fault.set(Some(fault));
    }
}

/// Rechecks the speaker once a second for as long as the window lives, which is as long as the
/// process does, so the effect is never dropped.
fn watch_faults(radio: Radio) {
    let tick = RwSignal::new(0_u64);
    let ui = ui();
    let spawned = std::thread::Builder::new()
        .name("lite-faults".to_owned())
        .spawn(move || {
            loop {
                std::thread::sleep(FAULT_POLL);
                ui.post(move || tick.update(|n| *n += 1));
            }
        });
    if let Err(error) = spawned {
        radio.fault.set(Some(error.to_string()));
        return;
    }
    std::mem::forget(RenderEffect::new(move |_| {
        tick.get();
        radio.poll_fault();
    }));
}

pub const SHEET: &str = css!(
    ":root {
        background-color: #0b0e13;
        color: #e3e7ee;
        font-family: sans-serif;
        font-size: 13px;
    }
    .lite { width: 100%; height: 100%; }
    .grow { flex-grow: 1; }
    .hidden { display: none; }
    .side {
        width: 264px;
        padding: 16px 14px;
        gap: 18px;
        background-color: #10141b;
        border-right: 1px solid #1e2530;
    }
    .brand { gap: 6px; align-items: baseline; }
    .brand__name { font-size: 19px; font-weight: 700; color: #22c8dc; }
    .brand__lite { font-size: 12px; color: #7d8799; }
    .radio {
        gap: 8px;
        align-items: center;
        padding: 8px 10px;
        background-color: #151b24;
        border: 1px solid #1e2530;
        border-radius: 6px;
    }
    .radio__dot { width: 8px; height: 8px; border-radius: 4px; background-color: #46d678; }
    .radio__name { font-size: 12px; color: #c9cfdb; }
    .section { gap: 10px; }
    .section__title { font-size: 10px; font-weight: 700; color: #22c8dc; }
    .knob { gap: 4px; }
    .knob__name { font-size: 11px; color: #7d8799; }
    .knob__level, .knob__number { gap: 8px; align-items: center; }
    .knob__slider { flex-grow: 1; }
    .knob__readout { min-width: 56px; font-size: 12px; color: #c9cfdb; }
    .knob__input { flex-grow: 1; }
    .knob__unit { font-size: 12px; color: #7d8799; }
    .main { flex-grow: 1; }
    .bar {
        padding: 10px 18px;
        gap: 24px;
        align-items: center;
        background-color: #10141b;
        border-bottom: 1px solid #1e2530;
    }
    .freq { align-items: baseline; }
    .digit {
        font-family: monospace;
        font-size: 34px;
        font-weight: 600;
        padding: 0 1px;
        border-radius: 4px;
    }
    .digit-group { margin-left: 10px; }
    .digit-lead { color: #2e3440; }
    .digit-picked { color: #ffc440; background-color: #2a2416; }
    .digit:hover { background-color: #1b2230; }
    .freq__unit { margin-left: 8px; font-size: 14px; color: #7d8799; }
    .freq__step { margin-left: 14px; font-size: 11px; color: #7d8799; }
    .meter { gap: 22px; align-items: center; }
    .meter__rows { gap: 8px; }
    .meter__row { gap: 8px; align-items: center; }
    .meter__floor { gap: 6px; }
    .meter__name { width: 40px; font-size: 11px; color: #7d8799; }
    .meter__bar { width: 220px; height: 10px; }
    .meter__spark { width: 220px; height: 20px; }
    .meter__value { min-width: 46px; font-family: monospace; font-size: 13px; }
    .meter__unit { font-size: 11px; color: #7d8799; }
    .view { flex-grow: 1; }
    .scope { flex-grow: 1; }
    .spectrum-wrap { height: 36%; position: relative; background-color: #080a0e; }
    .spectrum { width: 100%; flex-grow: 1; }
    .db-labels { position: absolute; top: 0; bottom: 0; left: 0; width: 40px; }
    .db { position: absolute; left: 6px; margin-top: -7px; font-size: 10px; color: #5d6779; }
    .ticks {
        height: 18px;
        position: relative;
        background-color: #080a0e;
        border-top: 1px solid #1e2530;
        border-bottom: 1px solid #1e2530;
    }
    .tick { position: absolute; top: 2px; font-size: 11px; color: #7d8799; margin-left: -24px; }
    .fall { flex-grow: 1; position: relative; background-color: #000; }
    .fall__image { position: absolute; top: 0; left: 0; right: 0; bottom: 0; }
    .tuned { position: absolute; top: 0; bottom: 0; width: 1px; background-color: #ff5252; }
    .picture {
        width: 340px;
        padding: 12px;
        gap: 8px;
        background-color: #10141b;
        border-left: 1px solid #1e2530;
    }
    .panel__title { font-size: 10px; font-weight: 700; color: #22c8dc; }
    .picture__frame { flex-grow: 1; position: relative; background-color: #000; border-radius: 4px; }
    .picture__image { position: absolute; top: 0; left: 0; right: 0; bottom: 0; }
    .picture__mode { font-size: 11px; color: #7d8799; }
    .output { height: 200px; background-color: #10141b; border-top: 1px solid #1e2530; }
    .output__head {
        padding: 8px 16px;
        gap: 14px;
        align-items: center;
        border-bottom: 1px solid #1e2530;
    }
    .output__name { font-size: 13px; font-weight: 700; color: #22c8dc; }
    .chips { gap: 8px; }
    .chip { gap: 5px; padding: 2px 8px; border-radius: 10px; background-color: #182030; }
    .chip__label { font-size: 11px; color: #7d8799; }
    .chip__value { font-size: 11px; font-weight: 600; }
    .output__count { font-size: 11px; color: #7d8799; }
    .output__lost { font-size: 11px; color: #ff6b6b; }
    .output__list { flex-grow: 1; }
    .entry { gap: 12px; padding: 3px 16px; }
    .entry__time { font-family: monospace; font-size: 12px; color: #5d6779; }
    .entry__kind { min-width: 80px; font-size: 12px; color: #22c8dc; }
    .entry__text { font-size: 12px; }
    .entry-dim { color: #7d8799; }
    .entry__fields { font-size: 12px; color: #7d8799; }
    .status { height: 22px; padding: 2px 16px; align-items: center; }
    .fault { color: #ff6b6b; font-size: 12px; }"
);
