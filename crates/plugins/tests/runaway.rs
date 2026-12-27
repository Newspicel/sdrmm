//! A plugin that never returns stops its own channel and leaves the caller free.

use std::{
    path::PathBuf,
    time::{Instant, SystemTime},
};

use num_complex::Complex;
use sdrmm_decoder::{Channel, ChannelCtx, ChannelOutputs, Decoder};
use sdrmm_plugins::{PluginModule, WasmDecoder};
use sdrmm_wire::present::FieldValue;

mod common;

const MANIFEST: &str = r#"{"abi":6,"decoder":{"descriptor":{"type_id":"runaway","name":"Runaway","bandwidth_hz":1000.0,"input_rate_hz":48000.0}}}"#;

fn plugin_path() -> PathBuf {
    common::wat_plugin(
        "runaway",
        common::ABI,
        MANIFEST,
        "(loop $forever (br $forever))\n    i32.const 0",
        "",
    )
}

#[test]
fn a_plugin_stuck_in_a_loop_stops_its_channel_with_a_visible_error() {
    let module = PluginModule::load(&plugin_path()).unwrap_or_else(|error| panic!("{error}"));
    let decoder =
        WasmDecoder::of(&module).unwrap_or_else(|| panic!("the plugin declares a decoder"));
    let settings = decoder.descriptor().defaults.clone().expect("defaults");
    let mut channel = decoder
        .open(ChannelCtx::at(48_000.0), &settings)
        .unwrap_or_else(|error| panic!("opens: {error}"));
    let iq = vec![Complex::new(0.0f32, 0.0); 256];
    let mut out = ChannelOutputs::default();
    let started = Instant::now();
    channel.process(&iq, &mut out);
    assert!(
        started.elapsed().as_secs_f64() < 5.0,
        "{:?}",
        started.elapsed()
    );
    let status = out.status.take().expect("the stop shows on the node");
    let FieldValue::Text(text) = &status.readouts[0].value else {
        panic!("a text readout");
    };
    assert_eq!(text, "stopped: took over 500 ms");
    let started = Instant::now();
    channel.process(&iq, &mut out);
    assert!(
        started.elapsed().as_millis() < 50,
        "a stopped channel returns at once"
    );
    assert_eq!(
        out.losses().skipped(),
        2,
        "the block that ran out of time and the one after it"
    );
}

/// A channel of a plugin whose block runs `process` and whose clock and position hooks run
/// `hook`.
fn hooked(process: &str, hook: &str) -> Box<dyn Channel> {
    let extra = format!(
        r#"(func (export "sdrmm_clock") (param i32 i64) {hook})
  (func (export "sdrmm_position") (param i32 i32 i32) {hook})"#
    );
    let text = common::wat_text(common::ABI, MANIFEST, process, &extra);
    let module = PluginModule::from_bytes("runaway".to_owned(), text.as_bytes(), None)
        .unwrap_or_else(|error| panic!("{error}"));
    let decoder =
        WasmDecoder::of(&module).unwrap_or_else(|| panic!("the plugin declares a decoder"));
    let settings = decoder
        .descriptor()
        .defaults
        .clone()
        .unwrap_or_else(|| panic!("defaults"));
    decoder
        .open(ChannelCtx::at(48_000.0), &settings)
        .unwrap_or_else(|error| panic!("opens: {error}"))
}

fn stop_reason(out: &mut ChannelOutputs) -> Option<String> {
    let status = out.status.take()?;
    let FieldValue::Text(text) = &status.readouts[0].value else {
        panic!("a text readout");
    };
    Some(text.clone())
}

#[test]
fn a_stopped_channel_gets_no_more_hook_calls() {
    let mut channel = hooked("i32.const 0", "(loop $forever (br $forever))");
    let iq = vec![Complex::new(0.0f32, 0.0); 256];
    let mut out = ChannelOutputs::default();
    channel.captured_at(SystemTime::now());
    channel.process(&iq, &mut out);
    assert_eq!(
        stop_reason(&mut out).as_deref(),
        Some("stopped: took over 500 ms")
    );
    let started = Instant::now();
    for _ in 0..10 {
        channel.captured_at(SystemTime::now());
        channel.position_changed(None);
        channel.process(&iq, &mut out);
    }
    assert!(
        started.elapsed().as_millis() < 400,
        "{:?}",
        started.elapsed()
    );
    assert_eq!(stop_reason(&mut out), None);
}

#[test]
fn a_stopped_channel_keeps_its_first_reason() {
    let mut channel = hooked(
        "(loop $forever (br $forever))\n    i32.const 0",
        "unreachable",
    );
    let iq = vec![Complex::new(0.0f32, 0.0); 256];
    let mut out = ChannelOutputs::default();
    channel.process(&iq, &mut out);
    assert_eq!(
        stop_reason(&mut out).as_deref(),
        Some("stopped: took over 500 ms")
    );
    channel.captured_at(SystemTime::now());
    channel.process(&iq, &mut out);
    assert_eq!(stop_reason(&mut out), None);
}

#[test]
fn a_stopped_channel_refuses_settings() {
    let mut channel = hooked("unreachable", "");
    let module = PluginModule::load(&plugin_path()).unwrap_or_else(|error| panic!("{error}"));
    let settings = WasmDecoder::of(&module)
        .and_then(|decoder| decoder.descriptor().defaults.clone())
        .expect("defaults");
    let mut out = ChannelOutputs::default();
    assert!(channel.apply(settings.clone(), &mut out).is_ok());
    channel.process(&[Complex::new(0.0f32, 0.0); 16], &mut out);
    assert!(channel.apply(settings, &mut out).is_err());
}
