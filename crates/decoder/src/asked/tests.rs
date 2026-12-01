use std::sync::LazyLock;

use num_complex::Complex;
use sdrmm_wire::{ChannelDescriptor, ChannelParams, ChannelSettings, NumberSpec, SettingField};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::reshape;
use crate::{Channel, ChannelCtx, ChannelError, ChannelOutputs, Decoder, Native, NativeChannel};

const NARROW_HZ: f64 = 1_000.0;

/// A span whose narrow mode caps its width, as a decoder whose settings depend on each other.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct SpanParams {
    wide: bool,
    width_hz: f64,
}

impl Default for SpanParams {
    fn default() -> Self {
        Self {
            wide: true,
            width_hz: 5_000.0,
        }
    }
}

static SPAN: LazyLock<ChannelDescriptor> = LazyLock::new(|| ChannelDescriptor {
    type_id: "span".to_owned(),
    input_rate_hz: 48_000.0,
    ..ChannelDescriptor::default()
});

struct SpanChannel;

impl Channel for SpanChannel {
    fn apply(&mut self, _: ChannelSettings, _: &mut ChannelOutputs) -> Result<(), ChannelError> {
        Ok(())
    }

    fn process(&mut self, _: &[Complex<f32>], _: &mut ChannelOutputs) {}
}

impl NativeChannel for SpanChannel {
    fn descriptor() -> &'static ChannelDescriptor {
        &SPAN
    }

    fn new(_: ChannelCtx, _: ChannelSettings) -> Result<Self, ChannelError> {
        Ok(Self)
    }
}

fn span_form() -> Vec<SettingField> {
    vec![SettingField::new(
        "width_hz",
        "BW",
        NumberSpec::hz(0.0, 20_000.0, 100.0),
    )]
}

fn decoder() -> Native<SpanParams> {
    Native::<SpanParams>::new::<SpanChannel>(|p| (0.0, p.width_hz))
        .form(span_form)
        .settle(|p| {
            if !p.wide {
                p.width_hz = p.width_hz.min(NARROW_HZ);
            }
        })
}

fn span(wide: bool, width_hz: f64) -> ChannelParams {
    ChannelParams::new("span", &SpanParams { wide, width_hz }).expect("span settings")
}

/// What a face sends after one edit: the settings it shows with `key` set to `value`.
fn edited(shown: &ChannelParams, key: &str, value: Value) -> ChannelParams {
    let mut settings = shown.settings.clone();
    settings[key] = value;
    ChannelParams::holding(shown.type_id(), settings)
}

fn narrowed(decoder: &dyn Decoder) -> ChannelParams {
    let wide = reshape(decoder, None, &span(true, 5_000.0)).expect("wide");
    assert_eq!(wide, span(true, 5_000.0));
    reshape(decoder, Some(&wide), &edited(&wide, "wide", json!(false))).expect("narrow")
}

#[test]
fn a_setting_the_decoder_shaped_comes_back_once_its_cause_is_gone() {
    let decoder = decoder();
    let narrow = narrowed(&decoder);
    assert_eq!(narrow.settings, span(false, NARROW_HZ).settings);
    assert_eq!(narrow.asked, Some(span(false, 5_000.0).settings));

    let back = reshape(
        &decoder,
        Some(&narrow),
        &edited(&narrow, "wide", json!(true)),
    );
    assert_eq!(back.expect("wide again"), span(true, 5_000.0));
}

#[test]
fn a_setting_the_operator_edits_replaces_what_was_asked() {
    let decoder = decoder();
    let narrow = narrowed(&decoder);
    let own = reshape(
        &decoder,
        Some(&narrow),
        &edited(&narrow, "width_hz", json!(800)),
    );
    let own = own.expect("an own width");
    assert_eq!(own, span(false, 800.0));

    let wide = reshape(&decoder, Some(&own), &edited(&own, "wide", json!(true)));
    assert_eq!(wide.expect("wide"), span(true, 800.0));
}

#[test]
fn a_number_in_another_json_form_is_no_edit() {
    let decoder = decoder();
    let narrow = narrowed(&decoder);
    let echoed = ChannelParams::holding("span", json!({"wide": false, "width_hz": 1000}));
    assert_eq!(
        reshape(&decoder, Some(&narrow), &echoed).expect("echo"),
        narrow
    );
}

#[test]
fn shaped_settings_survive_a_save_and_a_reload() {
    let decoder = decoder();
    let narrow = narrowed(&decoder);
    let saved = serde_json::to_string(&narrow).expect("saves");
    let loaded: ChannelParams = serde_json::from_str(&saved).expect("loads");
    let opened = reshape(&decoder, None, &loaded).expect("opens");
    assert_eq!(opened, narrow);

    let back = reshape(
        &decoder,
        Some(&opened),
        &edited(&opened, "wide", json!(true)),
    );
    assert_eq!(back.expect("wide again"), span(true, 5_000.0));
}

#[test]
fn settings_from_elsewhere_speak_for_themselves() {
    let decoder = decoder();
    let narrow = narrowed(&decoder);
    let held = span(true, 2_000.0);
    assert_eq!(
        reshape(&decoder, Some(&held), &narrow).expect("placed"),
        narrow
    );

    let stale = ChannelParams {
        settings: span(false, 300.0).settings,
        ..narrow.clone()
    };
    assert_eq!(reshape(&decoder, None, &stale).expect("reshaped"), narrow);
}

#[test]
fn an_edit_that_echoes_what_was_asked_still_lands() {
    let decoder = decoder();
    let narrow = narrowed(&decoder);
    let echoing = ChannelParams {
        asked: narrow.asked.clone(),
        ..edited(&narrow, "wide", json!(true))
    };
    assert_eq!(
        reshape(&decoder, Some(&narrow), &echoing).expect("wide again"),
        span(true, 5_000.0)
    );
}

#[test]
fn an_asked_setting_the_decoder_no_longer_takes_is_dropped() {
    let decoder = decoder();
    let stale = ChannelParams {
        asked: Some(span(false, 50_000.0).settings),
        ..span(false, NARROW_HZ)
    };
    assert_eq!(
        reshape(&decoder, None, &stale).expect("opens"),
        span(false, NARROW_HZ)
    );
    assert!(reshape(&decoder, None, &span(false, 50_000.0)).is_err());
}

#[test]
fn settings_left_to_the_defaults_ask_for_nothing() {
    let decoder = decoder();
    let bare = reshape(&decoder, None, &ChannelParams::bare("span")).expect("defaults");
    assert_eq!(bare, span(true, 5_000.0));
    let null = ChannelParams::holding("span", Value::Null);
    assert_eq!(reshape(&decoder, None, &null).expect("defaults"), bare);
}
