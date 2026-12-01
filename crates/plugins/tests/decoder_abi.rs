//! What crosses the decoder ABI beyond audio and events: pictures, symbols, the symbol request
//! and the squelch default, which ABIs load, and what a manifest may not declare.

use num_complex::Complex;
use sdrmm_decoder::{ChannelCtx, ChannelOutputs, Decoder, Tally};
use sdrmm_plugins::{PluginModule, WasmDecoder};
use sdrmm_wire::{
    ChannelParams, FrameSync, SignalSignature, SymbolPlane, SyncPulse,
    plugin::{ABI_VERSION, OutputHeader, Picture, PictureImage, plane_code, process},
};

mod common;

const MANIFEST: &str = r#"{"abi":6,"decoder":{"descriptor":{"type_id":"painter","name":"Painter","bandwidth_hz":1000.0,"input_rate_hz":48000.0}}}"#;
const HEADER_AT: u32 = 20_000;
const PICTURES_AT: u32 = 21_000;
const SYMBOLS_AT: u32 = 22_000;
const REFERENCE_AT: u32 = 22_500;
const SYMBOLS: [f32; 4] = [0.5, -0.5, 1.0, -1.0];
const REFERENCE: [f32; 2] = [1.0, -1.0];

fn pictures() -> Vec<u8> {
    let mut buffer = Vec::new();
    let frame = Picture {
        width: 2,
        height: 1,
        luma: &[10, 20],
        rgb: &[],
        image: None,
    };
    let image = Picture {
        width: 1,
        height: 1,
        luma: &[30],
        rgb: &[1, 2, 3],
        image: Some(PictureImage {
            source: "painter".to_owned(),
            mode: "Test".to_owned(),
            complete: true,
            lines: 1,
        }),
    };
    frame
        .write(&mut buffer)
        .unwrap_or_else(|error| panic!("{error}"));
    image
        .write(&mut buffer)
        .unwrap_or_else(|error| panic!("{error}"));
    buffer
}

fn floats(values: &[f32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect()
}

fn painter() -> WasmDecoder {
    painting(common::ABI, plane_code(Some(SymbolPlane::Level)))
        .unwrap_or_else(|error| panic!("{error}"))
}

/// A plugin built for `abi` whose every block draws a frame and an image, and taps symbols on
/// plane word `plane` only when asked.
fn painting(abi: u32, plane: u32) -> Result<WasmDecoder, String> {
    painting_when(abi, plane, process::WANT_SYMBOLS, true)
}

/// A plugin that hands its block over only while its process flags have `flag` as `set`.
fn painting_when(abi: u32, plane: u32, flag: u32, set: bool) -> Result<WasmDecoder, String> {
    let pictures = pictures();
    let header = OutputHeader {
        pictures_ptr: PICTURES_AT,
        pictures_len: pictures.len() as u32,
        symbols_ptr: SYMBOLS_AT,
        symbols_len: SYMBOLS.len() as u32,
        reference_ptr: REFERENCE_AT,
        reference_len: REFERENCE.len() as u32,
        plane,
        symbol_rate: 4_800.0,
        mer_db: 21.0,
        freq_error_hz: -7.5,
        ..OutputHeader::default()
    };
    let data = |at: u32, bytes: &[u8]| {
        format!(r#"(data (i32.const {at}) "{}")"#, common::wat_bytes(bytes))
    };
    let extra = [
        data(HEADER_AT, &header.to_bytes()),
        data(PICTURES_AT, &pictures),
        data(SYMBOLS_AT, &floats(&SYMBOLS)),
        data(REFERENCE_AT, &floats(&REFERENCE)),
    ]
    .join("\n  ");
    let (then, otherwise) = if set { (HEADER_AT, 0) } else { (0, HEADER_AT) };
    let process = format!(
        "local.get 2\n    i32.const {flag}\n    i32.and\n    if (result i32) i32.const {then} else i32.const {otherwise} end"
    );
    let text = common::wat_text(abi, MANIFEST, &process, &extra);
    let module = PluginModule::from_bytes("painter".to_owned(), text.as_bytes(), None)
        .map_err(|error| error.to_string())?;
    Ok(WasmDecoder::of(&module).unwrap_or_else(|| panic!("the plugin declares a decoder")))
}

fn run(wanted: bool) -> ChannelOutputs {
    run_on(&painter(), wanted)
}

fn run_on(decoder: &WasmDecoder, wanted: bool) -> ChannelOutputs {
    run_watched(decoder, wanted, true)
}

fn run_watched(decoder: &WasmDecoder, wanted: bool, watched: bool) -> ChannelOutputs {
    let Some(settings) = decoder.descriptor().defaults.clone() else {
        panic!("defaults");
    };
    let mut channel = decoder
        .open(ChannelCtx::at(48_000.0), &settings)
        .unwrap_or_else(|error| panic!("opens: {error}"));
    assert!(
        channel.needs_gated_input(),
        "a plugin without the hook is gated"
    );
    let mut out = ChannelOutputs::default();
    out.symbols.set_wanted(wanted);
    out.set_video_wanted(watched);
    channel.process(&[Complex::new(0.0, 0.0); 64], &mut out);
    out
}

#[test]
fn pictures_and_symbols_cross_when_symbols_are_wanted() {
    let out = run(true);
    assert_eq!(out.video().len(), 1);
    assert_eq!(out.video()[0].luma, [10, 20]);
    assert_eq!(out.images().len(), 1);
    let image = &out.images()[0];
    assert_eq!((image.source.as_ref(), image.lines), ("painter", 1));
    assert_eq!(image.picture.rgb, [1, 2, 3]);
    let tap = &out.symbols;
    assert_eq!(tap.plane, Some(SymbolPlane::Level));
    assert_eq!(tap.symbols, SYMBOLS);
    assert_eq!(tap.reference, REFERENCE);
    assert_eq!(tap.symbol_rate, 4_800.0);
    assert_eq!((tap.mer_db, tap.freq_error_hz), (21.0, -7.5));
}

#[test]
fn an_unwatched_channel_drops_the_frames_and_keeps_the_images() {
    let out = run_watched(&painter(), true, false);
    assert!(out.video().is_empty(), "a frame was kept for nobody");
    assert_eq!(out.images().len(), 1);
}

#[test]
fn the_plugin_hears_that_nobody_watches() {
    let quiet = painting_when(
        common::ABI,
        plane_code(Some(SymbolPlane::Level)),
        process::UNWATCHED_VIDEO,
        false,
    )
    .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(run_watched(&quiet, true, true).video().len(), 1);
    assert!(run_watched(&quiet, true, false).images().is_empty());
}

#[test]
fn the_symbol_request_reaches_the_plugin() {
    let out = run(false);
    assert!(out.video().is_empty() && out.images().is_empty());
    assert_eq!(out.symbols.plane, None);
    assert!(out.status.is_none(), "{:?}", out.status);
}

#[test]
fn carriers_cross_on_their_own_plane() {
    let decoder = painting(ABI_VERSION, plane_code(Some(SymbolPlane::Carriers)))
        .unwrap_or_else(|error| panic!("{error}"));
    let out = run_on(&decoder, true);
    assert_eq!(out.symbols.plane, Some(SymbolPlane::Carriers));
    assert_eq!(out.symbols.symbols, SYMBOLS);
}

#[test]
fn a_decoder_names_its_build_by_the_bytes_it_was_built_from() {
    let build = |plane| {
        let decoder = painting(ABI_VERSION, plane_code(Some(plane))).expect("loads");
        decoder.build().map(str::to_owned)
    };
    let level = build(SymbolPlane::Level);
    assert!(level.is_some());
    assert_eq!(level, build(SymbolPlane::Level));
    assert_ne!(level, build(SymbolPlane::Carriers));
}

#[test]
fn a_plugin_newer_or_older_than_the_host_is_refused() {
    for abi in [ABI_VERSION - 1, ABI_VERSION + 1] {
        let refused = painting(abi, 0);
        let Err(error) = refused else {
            panic!("ABI {abi} must be refused");
        };
        assert!(error.contains(&format!("ABI {abi}")), "{error}");
    }
}

#[test]
fn an_unknown_plane_stops_the_channel_on_its_face() {
    let decoder = painting(ABI_VERSION, 9).unwrap_or_else(|error| panic!("{error}"));
    let out = run_on(&decoder, true);
    assert_eq!(out.symbols.plane, None);
    let face = format!("{:?}", out.status);
    assert!(face.contains("unknown symbol plane 9"), "{face}");
}

#[test]
fn a_plugin_that_declares_trunking_is_refused() {
    let manifest = r#"{"abi":6,"decoder":{"descriptor":{"type_id":"trunker","name":"Trunker","bandwidth_hz":1000.0,"input_rate_hz":48000.0,"trunking":{"slots":2,"schemes":[]}}}}"#;
    let text = common::wat_text(common::ABI, manifest, "i32.const 0", "");
    let refused = PluginModule::from_bytes("trunker".to_owned(), text.as_bytes(), None);
    let Err(error) = refused else {
        panic!("a trunking plugin must be refused");
    };
    assert!(error.to_string().contains("trunking"), "{error}");
}

#[test]
fn a_frame_sync_signal_id_cannot_search_is_refused() {
    let sync = FrameSync {
        symbol_rate_hz: 30_000.0,
        deviation_hz: 1_200.0,
        pulse: SyncPulse::Gaussian {
            bt: 0.5,
            pulse_span: 3,
            matched_span: 3,
        },
        bits: 24,
        tolerance: 1,
        patterns: vec![0x00AA_B468],
        min_hits: 2,
    };
    let signature = SignalSignature::synced("Probe voice", 6_250.0, sync);
    let mut manifest: serde_json::Value =
        serde_json::from_str(MANIFEST).unwrap_or_else(|error| panic!("{error}"));
    manifest["decoder"]["descriptor"]["signatures"] = serde_json::json!([signature]);
    let text = common::wat_text(common::ABI, &manifest.to_string(), "i32.const 0", "");
    let refused = PluginModule::from_bytes("bad-sync".to_owned(), text.as_bytes(), None);
    let Err(error) = refused else {
        panic!("a plugin with an unsearchable frame sync must be refused");
    };
    assert!(error.to_string().contains("Probe voice"), "{error}");
}

#[test]
fn a_decoder_without_the_control_call_is_refused() {
    let text = common::wat_text(common::ABI, MANIFEST, "i32.const 0", "").replace(
        r#"(func (export "sdrmm_call")"#,
        r#"(func (export "sdrmm_unused_call")"#,
    );
    let refused = PluginModule::from_bytes("no-call".to_owned(), text.as_bytes(), None);
    let Err(error) = refused else {
        panic!("a decoder without sdrmm_call must be refused");
    };
    assert!(error.to_string().contains("sdrmm_call"), "{error}");
}

/// A decoder whose filter call traps, as a panic does, leaving a flag that traps every later
/// control call on the same instance, as a lock the panic held would.
fn tearing() -> WasmDecoder {
    let torn = r#"(global $torn (mut i32) (i32.const 0))
  (func $call (export "sdrmm_call") (param $op i32) (param $ptr i32) (param $len i32) (result i64)
    global.get $torn
    if unreachable end
    local.get $op
    i32.const 3
    i32.eq
    if
      i32.const 1
      global.set $torn
      unreachable
    end
    local.get $op
    local.get $ptr
    local.get $len
    call $answer)"#;
    let text = common::wat_text(common::ABI, MANIFEST, "i32.const 0", torn).replace(
        r#"(func (export "sdrmm_call")"#,
        r#"(func $answer (export "sdrmm_answer")"#,
    );
    let module = PluginModule::from_bytes("tearing".to_owned(), text.as_bytes(), None)
        .unwrap_or_else(|error| panic!("{error}"));
    WasmDecoder::of(&module).unwrap_or_else(|| panic!("the plugin declares a decoder"))
}

fn params(decoder: &WasmDecoder) -> ChannelParams {
    let Some(defaults) = decoder.descriptor().defaults.clone() else {
        panic!("defaults");
    };
    defaults.params
}

#[test]
fn a_trap_in_a_control_call_names_the_trap() {
    let decoder = tearing();
    let Err(error) = decoder.filter(&params(&decoder)) else {
        panic!("the filter call traps");
    };
    let error = error.to_string();
    assert!(error.contains("unreachable"), "{error}");
    assert!(!error.contains("backtrace"), "{error}");
}

#[test]
fn a_control_call_after_a_trap_runs_on_a_fresh_instance() {
    let decoder = tearing();
    let params = params(&decoder);
    assert!(decoder.filter(&params).is_err());
    let normalized = decoder
        .normalize(&params)
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(normalized.settings, serde_json::json!({}));
}

#[test]
fn what_a_plugin_writes_on_a_retune_comes_out_with_the_retune() {
    let header = OutputHeader {
        rejected: 1,
        ..OutputHeader::default()
    };
    let extra = format!(
        r#"(data (i32.const {HEADER_AT}) "{}")
  (func (export "sdrmm_retuned") (param i32))"#,
        common::wat_bytes(&header.to_bytes())
    );
    let text = common::wat_text(
        common::ABI,
        MANIFEST,
        &format!("i32.const {HEADER_AT}"),
        &extra,
    );
    let module = PluginModule::from_bytes("cut".to_owned(), text.as_bytes(), None)
        .unwrap_or_else(|error| panic!("{error}"));
    let decoder = WasmDecoder::of(&module).unwrap_or_else(|| panic!("a decoder"));
    let settings = decoder.descriptor().defaults.clone().expect("defaults");
    let mut channel = decoder
        .open(ChannelCtx::at(48_000.0), &settings)
        .unwrap_or_else(|error| panic!("opens: {error}"));
    let mut out = ChannelOutputs::default();
    channel.retuned(&mut out);
    assert_eq!(
        out.losses(),
        Tally::new(1, 0),
        "the block the retune wrote went out with it"
    );
}

#[test]
fn the_plugin_is_told_its_largest_block() {
    let rejected_at = HEADER_AT + 4 * 7;
    let process = format!(
        "i32.const {rejected_at}\n    local.get 0\n    i32.store\n    i32.const {HEADER_AT}"
    );
    let text = common::wat_text(common::ABI, MANIFEST, &process, "");
    let module = PluginModule::from_bytes("sized".to_owned(), text.as_bytes(), None)
        .unwrap_or_else(|error| panic!("{error}"));
    let decoder = WasmDecoder::of(&module).unwrap_or_else(|| panic!("a decoder"));
    let settings = decoder.descriptor().defaults.clone().expect("defaults");
    let ctx = ChannelCtx {
        input_rate: 48_000.0,
        largest_block: 77,
    };
    let mut channel = decoder
        .open(ctx, &settings)
        .unwrap_or_else(|error| panic!("opens: {error}"));
    let mut out = ChannelOutputs::default();
    channel.process(&[Complex::new(0.0, 0.0); 64], &mut out);
    assert_eq!(
        out.losses(),
        Tally::new(77, 0),
        "the handle the plugin made of its block comes back as its rejects"
    );
}

#[test]
fn a_plugins_losses_add_to_the_hosts_own() {
    let header = OutputHeader {
        rejected: 1,
        skipped: 2,
        ..OutputHeader::default()
    };
    let extra = format!(
        r#"(data (i32.const {HEADER_AT}) "{}")
  (func (export "sdrmm_retuned") (param i32) unreachable)"#,
        common::wat_bytes(&header.to_bytes())
    );
    let text = common::wat_text(
        common::ABI,
        MANIFEST,
        &format!("i32.const {HEADER_AT}"),
        &extra,
    );
    let module = PluginModule::from_bytes("lossy".to_owned(), text.as_bytes(), None)
        .unwrap_or_else(|error| panic!("{error}"));
    let decoder = WasmDecoder::of(&module).unwrap_or_else(|| panic!("a decoder"));
    let settings = decoder.descriptor().defaults.clone().expect("defaults");
    let mut channel = decoder
        .open(ChannelCtx::at(48_000.0), &settings)
        .unwrap_or_else(|error| panic!("opens: {error}"));
    let mut total = Tally::default();
    let mut block = |channel: &mut Box<dyn sdrmm_decoder::Channel>| {
        let mut out = ChannelOutputs::default();
        channel.process(&[Complex::new(0.0, 0.0); 64], &mut out);
        total += out.losses();
        out.losses()
    };
    assert_eq!(block(&mut channel), Tally::new(1, 2));
    assert_eq!(
        block(&mut channel),
        Tally::new(1, 2),
        "a delta, not a running total"
    );
    channel.retuned(&mut ChannelOutputs::default());
    assert_eq!(
        block(&mut channel),
        Tally::new(0, 1),
        "the host skips the stopped channel"
    );
    assert_eq!(total, Tally::new(2, 5));
}
