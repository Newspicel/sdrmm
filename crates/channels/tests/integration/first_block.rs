#![allow(clippy::unwrap_used, clippy::expect_used)]
//! A channel opened for its host's largest block allocates nothing on the DSP thread before it
//! has something to say: not on its first block, and not when the receiver's LO artifact moves.

use num_complex::Complex;
use sdrmm_decoder::{AUDIO_RATE, Channel, ChannelCtx, ChannelOutputs};
use sdrmm_test_support::measure_allocs;
use sdrmm_wire::{ChannelDescriptor, ChannelSettings, Control, SettingField};
use serde_json::Value;

/// The block a narrow channel gets from a fast radio.
const SHORT: usize = 96;
const NOISE_AMPLITUDE: f32 = 0.1;
const SLACK: usize = 64;

/// The longest block the engine hands a channel fed at `rate`: the one it cuts for a radio
/// running at that same rate, and the slack it holds on top.
fn longest_block(rate: f64) -> usize {
    let cut = if rate >= 8_192_000.0 {
        8_192
    } else if rate >= 4_096_000.0 {
        4_096
    } else {
        2_048
    };
    cut + SLACK
}

/// The channel `settings` open, told its blocks carry at most `block` samples. None where the
/// decoder refuses them.
fn opened(settings: &ChannelSettings, block: usize) -> Option<Box<dyn Channel>> {
    let ctx = ChannelCtx {
        input_rate: sdrmm_decoder::input_rate(&settings.params),
        largest_block: block,
    };
    sdrmm_decoder::create(ctx, settings).ok()
}

fn defaults(descriptor: &ChannelDescriptor) -> ChannelSettings {
    descriptor.defaults.clone().expect("defaults")
}

/// Settings a face reaches from the defaults, and the change that got there.
struct Reached {
    change: String,
    settings: ChannelSettings,
}

/// Every value `control` offers to pick: a choice's options, a toggle's two sides, a number's
/// presets and its two ends. A preset sets several keys, so it comes as an object under no key.
fn offered(control: &Control) -> Vec<Value> {
    match control {
        Control::Choice { options } => options.iter().map(|option| option.value.clone()).collect(),
        Control::Toggle => vec![Value::Bool(false), Value::Bool(true)],
        Control::Number(spec) => spec
            .presets
            .iter()
            .map(|preset| preset.value.clone())
            .chain([spec.min, spec.max].into_iter().flatten().map(Value::from))
            .collect(),
        Control::Preset { options } => options
            .iter()
            .map(|option| Value::Object(option.values.clone()))
            .collect(),
        Control::Live { fallback } => offered(fallback),
        _ => Vec::new(),
    }
}

fn set(settings: &mut Value, key: &str, value: Value) {
    let mut at = settings;
    for part in key.split('.') {
        if !at.is_object() {
            *at = Value::Object(serde_json::Map::new());
        }
        at = &mut at[part];
    }
    *at = value;
}

/// The defaults with `field` on show: each field it waits on set to the first value that
/// shows it. None where it shows for no one value.
fn showing(descriptor: &ChannelDescriptor, field: &SettingField) -> Option<ChannelSettings> {
    let mut settings = defaults(descriptor);
    for condition in &field.when {
        let shows = condition.any_of.first()?.clone();
        set(&mut settings.params.settings, &condition.key, shows);
    }
    Some(settings)
}

/// The defaults, then every pick of every field of the form, one field at a time.
fn reachable(descriptor: &ChannelDescriptor) -> Vec<Reached> {
    let mut reached = vec![Reached {
        change: "defaults".to_owned(),
        settings: defaults(descriptor),
    }];
    for field in &descriptor.settings {
        let Some(shown) = showing(descriptor, field) else {
            continue;
        };
        for value in offered(&field.control) {
            let mut settings = shown.clone();
            let change = format!("{} = {value}", field.key);
            match (&field.control, value) {
                (Control::Preset { .. }, Value::Object(values)) => {
                    for (key, value) in values {
                        set(&mut settings.params.settings, &key, value);
                    }
                }
                (_, value) => set(&mut settings.params.settings, &field.key, value),
            }
            if settings != shown || field.when.is_empty() {
                reached.push(Reached { change, settings });
            }
        }
    }
    reached
}

/// Outputs with the room the engine holds for a block of `block` samples at `rate`.
pub(crate) fn host_outputs(block: usize, rate: f64) -> ChannelOutputs {
    let frames = (block as f64 * f64::from(AUDIO_RATE) / rate).ceil() as usize + SLACK;
    let mut out = ChannelOutputs::default();
    out.audio_pcm.reserve(2 * frames);
    out.events.reserve(16);
    out
}

fn noise(len: usize) -> Vec<Complex<f32>> {
    let mut iq = vec![Complex::new(0.0, 0.0); len];
    sdrmm_modem::synth::add_noise(&mut iq, 0x5EED, NOISE_AMPLITUDE);
    iq
}

/// Whether the block said something, which is the one thing a first block may allocate for.
pub(crate) fn spoke(out: &ChannelOutputs) -> bool {
    !out.events.is_empty() || out.status.is_some() || !out.images().is_empty()
}

/// The allocations of the first block of `settings` at `block` samples, where they are a fault:
/// the decoder opened and the block said nothing.
fn first_block_allocations(settings: &ChannelSettings, block: usize) -> Option<u64> {
    let mut channel = opened(settings, block)?;
    let rate = sdrmm_decoder::input_rate(&settings.params);
    let iq = noise(block);
    let mut out = host_outputs(block, rate);
    let now = std::time::SystemTime::now();
    let allocations = measure_allocs(|| {
        channel.position_changed(None);
        channel.captured_at(now);
        channel.lo_artifact_at(Some(rate / 8.0));
        channel.process(&iq, &mut out);
    });
    (allocations > 0 && !spoke(&out)).then_some(allocations)
}

#[test]
fn every_channel_grows_nothing_on_its_first_block() {
    let mut growing = Vec::new();
    for descriptor in sdrmm_decoder::descriptors() {
        for reached in reachable(&descriptor) {
            let rate = sdrmm_decoder::input_rate(&reached.settings.params);
            for block in [SHORT, longest_block(rate)] {
                if let Some(allocations) = first_block_allocations(&reached.settings, block) {
                    growing.push(format!(
                        "{} {} at {block} samples: {allocations}",
                        descriptor.type_id, reached.change
                    ));
                }
            }
        }
    }
    assert!(
        growing.is_empty(),
        "allocations on a silent first block: {growing:#?}"
    );
}

#[test]
fn every_decoder_opens_on_its_defaults() {
    for descriptor in sdrmm_decoder::descriptors() {
        assert!(
            opened(&defaults(&descriptor), SHORT).is_some(),
            "{}",
            descriptor.type_id
        );
    }
}

#[test]
fn the_lo_artifact_moves_without_allocating() {
    for descriptor in sdrmm_decoder::descriptors() {
        let settings = defaults(&descriptor);
        let rate = sdrmm_decoder::input_rate(&settings.params);
        let mut channel = opened(&settings, SHORT).expect("opens");
        let mut out = host_outputs(SHORT, rate);
        channel.process(&noise(SHORT), &mut out);
        let allocations = measure_allocs(|| {
            channel.lo_artifact_at(Some(0.0));
            channel.lo_artifact_at(Some(rate / 8.0));
            channel.lo_artifact_at(None);
        });
        assert_eq!(allocations, 0, "{}", descriptor.type_id);
    }
}
