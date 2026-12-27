use std::sync::LazyLock;

use sdrmm_wire::{ChannelParams, EncoderDescriptor, EventKind, RadioContact};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::*;
use crate::encoder::{
    EncoderBase, EncoderError, EncoderParams, Exchange, Heard, Modulator, NativeEncoder,
    NativeModulator, TxPayload, encoder, encoder_refusal, encoder_registry, generic_mask,
    install_encoders, land_mobile_mask,
};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct ToneParams {
    width_hz: f64,
}

static TONE: LazyLock<ChannelDescriptor> = LazyLock::new(|| ChannelDescriptor {
    type_id: "tone".to_owned(),
    input_rate_hz: 48_000.0,
    ..ChannelDescriptor::default()
});

struct ToneChannel;

impl Channel for ToneChannel {
    fn apply(&mut self, _: ChannelSettings, _out: &mut ChannelOutputs) -> Result<(), ChannelError> {
        Ok(())
    }

    fn process(&mut self, _: &[Complex<f32>], _: &mut ChannelOutputs) {}
}

impl NativeChannel for ToneChannel {
    fn descriptor() -> &'static ChannelDescriptor {
        &TONE
    }

    fn new(ctx: ChannelCtx, _: ChannelSettings) -> Result<Self, ChannelError> {
        check_input_rate(ctx, Self::descriptor())?;
        Ok(Self)
    }
}

/// Opens only on a width of at least 1 kHz, as a channel whose decoder settles its settings.
struct WideTone;

impl Channel for WideTone {
    fn apply(&mut self, _: ChannelSettings, _out: &mut ChannelOutputs) -> Result<(), ChannelError> {
        Ok(())
    }

    fn process(&mut self, _: &[Complex<f32>], _: &mut ChannelOutputs) {}
}

impl NativeChannel for WideTone {
    fn descriptor() -> &'static ChannelDescriptor {
        &TONE
    }

    fn new(_: ChannelCtx, settings: ChannelSettings) -> Result<Self, ChannelError> {
        let params: ToneParams = settings
            .params
            .parse()
            .map_err(ChannelError::InvalidSettings)?;
        if params.width_hz >= 1_000.0 {
            Ok(Self)
        } else {
            Err(ChannelError::InvalidSettings("too narrow".to_owned()))
        }
    }
}

struct ToneModulator;

impl Modulator for ToneModulator {
    fn submit(&mut self, _: TxPayload) -> Result<(), EncoderError> {
        Ok(())
    }

    fn generate(&mut self, _: &mut [Complex<f32>]) -> usize {
        0
    }
}

impl NativeModulator for ToneModulator {
    type Settings = ToneParams;

    fn rate_hz() -> f64 {
        48_000.0
    }

    fn new(_: &ToneParams) -> Result<Self, EncoderError> {
        Ok(Self)
    }
}

static TONE_RECIPES: &[sdrmm_modem::synth::Recipe] = &[sdrmm_modem::synth::Recipe {
    stem: "tone_48k",
    rate: 48_000.0,
    note: "tone channel -> nothing",
    iq: || Ok(Vec::new()),
}];

fn built_in_decoders() -> Vec<Arc<dyn Decoder>> {
    vec![Arc::new(
        Native::<ToneParams>::new::<ToneChannel>(|p| (-p.width_hz / 2.0, p.width_hz / 2.0))
            .recipes(TONE_RECIPES),
    )]
}

fn built_in_encoders() -> Vec<Arc<dyn Encoder>> {
    let base = EncoderBase {
        type_id: "tone",
        name: "Tone",
        summary: "A test tone",
    };
    vec![Arc::new(NativeEncoder::new::<ToneModulator>(base, |p| {
        p.width_hz
    }))]
}

fn installed() {
    install(built_in_decoders, built_in_encoders);
}

fn tone(width_hz: f64) -> ChannelParams {
    ChannelParams::new("tone", &ToneParams { width_hz }).expect("tone settings")
}

struct Plugin(ChannelDescriptor);

impl Decoder for Plugin {
    fn descriptor(&self) -> &ChannelDescriptor {
        &self.0
    }

    fn open(
        &self,
        _: ChannelCtx,
        settings: &ChannelSettings,
    ) -> Result<Box<dyn Channel>, ChannelError> {
        Err(ChannelError::UnknownType(
            settings.params.type_id().to_owned(),
        ))
    }

    fn layout(&self, params: &ChannelParams) -> Result<ChannelLayout, ChannelError> {
        Err(ChannelError::UnknownType(params.type_id().to_owned()))
    }

    fn filter(&self, _: &ChannelParams) -> Result<sdrmm_wire::FilterSpec, ChannelError> {
        Ok(sdrmm_wire::FilterSpec::Passthrough)
    }

    fn normalize(&self, params: &ChannelParams) -> Result<ChannelParams, ChannelError> {
        Ok(params.clone())
    }
}

fn plugin(type_id: &str) -> Arc<dyn Decoder> {
    Arc::new(Plugin(ChannelDescriptor {
        type_id: type_id.to_owned(),
        ..ChannelDescriptor::default()
    }))
}

struct PluginEncoder(EncoderDescriptor);

impl Encoder for PluginEncoder {
    fn descriptor(&self) -> &EncoderDescriptor {
        &self.0
    }

    fn open(&self, params: &EncoderParams) -> Result<Box<dyn Modulator>, EncoderError> {
        Err(EncoderError::Unknown(params.type_id.clone()))
    }

    fn compose(&self, _: &Value) -> Result<TxPayload, EncoderError> {
        Err(EncoderError::NoMessages(self.0.type_id.clone()))
    }

    fn width_hz(&self, _: &EncoderParams) -> Result<f64, EncoderError> {
        Ok(self.0.bandwidth_hz)
    }
}

fn plugin_encoder(type_id: &str) -> Arc<dyn Encoder> {
    Arc::new(PluginEncoder(EncoderDescriptor {
        type_id: type_id.to_owned(),
        ..EncoderDescriptor::default()
    }))
}

#[test]
fn a_native_decoder_lays_out_its_own_settings() {
    installed();
    let params = tone(10_000.0);
    assert_eq!(occupied_band(&params), (-5_000.0, 5_000.0));
    assert_eq!(input_rate(&params), 48_000.0);
    assert_eq!(audio_channels(&params), 1);
    let defaults = default_settings("tone").expect("tone has defaults");
    assert_eq!(defaults.params.type_id(), "tone");
}

#[test]
fn a_native_decoder_opens_its_channel_with_settled_settings() {
    let decoder = Native::<ToneParams>::new::<WideTone>(|_| (0.0, 0.0))
        .settle(|p| p.width_hz = p.width_hz.max(1_000.0));
    let ctx = ChannelCtx::at(48_000.0);
    assert!(
        decoder
            .open(ctx, &ChannelSettings::new(0.0, tone(10.0)))
            .is_ok()
    );
}

fn tone_form() -> Vec<sdrmm_wire::SettingField> {
    vec![sdrmm_wire::SettingField::new(
        "width_hz",
        "BW",
        sdrmm_wire::NumberSpec::hz(0.0, 20_000.0, 100.0),
    )]
}

fn at_most_5_khz(p: &ToneParams) -> Result<(), ChannelError> {
    if p.width_hz <= 5_000.0 {
        Ok(())
    } else {
        Err(ChannelError::InvalidSettings("wider than 5 kHz".to_owned()))
    }
}

fn refused_at_every_door(decoder: &dyn Decoder, params: &ChannelParams) -> bool {
    let ctx = ChannelCtx::at(48_000.0);
    let refused =
        |result: Result<(), ChannelError>| matches!(result, Err(ChannelError::InvalidSettings(_)));
    refused(
        decoder
            .open(ctx, &ChannelSettings::new(0.0, params.clone()))
            .map(drop),
    ) && refused(decoder.layout(params).map(drop))
        && refused(decoder.filter(params).map(drop))
        && refused(decoder.normalize(params).map(drop))
}

#[test]
fn every_door_of_a_native_decoder_refuses_a_value_off_its_form() {
    let decoder = Native::<ToneParams>::new::<WideTone>(|_| (0.0, 0.0)).form(tone_form);
    assert!(refused_at_every_door(&decoder, &tone(50_000.0)));
    let ctx = ChannelCtx::at(48_000.0);
    assert!(
        decoder
            .open(ctx, &ChannelSettings::new(0.0, tone(20_000.0)))
            .is_ok()
    );
}

#[test]
fn a_rule_runs_at_every_door_after_the_settings_settle() {
    let decoder = Native::<ToneParams>::new::<WideTone>(|_| (0.0, 0.0))
        .form(tone_form)
        .settle(|p| p.width_hz = p.width_hz.max(1_000.0))
        .check(at_most_5_khz);
    assert!(refused_at_every_door(&decoder, &tone(6_000.0)));
    let ctx = ChannelCtx::at(48_000.0);
    assert!(
        decoder
            .open(ctx, &ChannelSettings::new(0.0, tone(10.0)))
            .is_ok()
    );
}

fn tone_params(width_hz: f64) -> EncoderParams {
    EncoderParams::new("tone", &ToneParams { width_hz }).expect("tone settings")
}

#[test]
fn every_door_of_a_native_encoder_refuses_a_value_off_its_form() {
    let base = EncoderBase {
        type_id: "tone",
        name: "Tone",
        summary: "A test tone",
    };
    let encoder = NativeEncoder::new::<ToneModulator>(base, |p| p.width_hz).form(tone_form);
    let wide = tone_params(50_000.0);
    assert!(matches!(
        encoder.open(&wide).map(drop),
        Err(EncoderError::Settings { .. })
    ));
    assert!(matches!(
        encoder.width_hz(&wide),
        Err(EncoderError::Settings { .. })
    ));
    let fits = tone_params(20_000.0);
    assert!(encoder.open(&fits).is_ok());
    assert_eq!(encoder.width_hz(&fits).ok(), Some(20_000.0));
}

struct Echo;

impl Exchange for Echo {
    fn set(&mut self, _: &Value) -> Result<(), EncoderError> {
        Ok(())
    }

    fn answer(&mut self, heard: &Heard<'_>) -> Result<Option<Value>, EncoderError> {
        Ok(Some(heard.event.data()))
    }

    fn heard(&mut self, _: &Heard<'_>) -> Option<RadioContact> {
        None
    }

    fn sent(&mut self, _: &Value, _: &str) -> Option<RadioContact> {
        None
    }
}

#[test]
fn an_encoder_that_answers_lists_its_kinds_and_opens_an_exchange() {
    let base = EncoderBase {
        type_id: "tone",
        name: "Tone",
        summary: "A test tone",
    };
    let silent = NativeEncoder::new::<ToneModulator>(base, |p| p.width_hz);
    assert!(silent.descriptor().answers.is_empty());
    assert!(silent.exchange().is_none());

    let probe = || vec![EventKind::named("probe")];
    let answering =
        NativeEncoder::new::<ToneModulator>(base, |p| p.width_hz).answers(probe, || Box::new(Echo));
    assert_eq!(answering.descriptor().answers, probe());
    let event = sdrmm_wire::DecoderEvent::tagged(EventKind::named("probe"), &"hello");
    let heard = Heard {
        event: &event,
        at: "2026-11-07T15:00:00Z",
        freq_hz: 14_074_000.0,
    };
    let mut exchange = answering.exchange().expect("an exchange");
    assert_eq!(
        exchange.answer(&heard).expect("answers"),
        Some(Value::from("hello"))
    );
}

#[test]
fn an_encoder_without_a_mask_of_its_own_is_held_to_the_generic_one_around_its_width() {
    let base = EncoderBase {
        type_id: "tone",
        name: "Tone",
        summary: "A test tone",
    };
    let bare = NativeEncoder::new::<ToneModulator>(base, |p| p.width_hz).form(tone_form);
    let fits = tone_params(20_000.0);
    assert_eq!(bare.mask(&fits).ok(), Some(generic_mask(20_000.0)));
    assert_eq!(
        bare.descriptor().mask,
        Some(generic_mask(ToneParams::default().width_hz))
    );
    let masked = NativeEncoder::new::<ToneModulator>(base, |p| p.width_hz)
        .form(tone_form)
        .masked(|p| land_mobile_mask(p.width_hz));
    assert_eq!(masked.mask(&fits).ok(), Some(land_mobile_mask(20_000.0)));
    assert!(matches!(
        masked.mask(&tone_params(50_000.0)),
        Err(EncoderError::Settings { .. })
    ));

    let plugin = PluginEncoder(EncoderDescriptor {
        type_id: "probe".to_owned(),
        bandwidth_hz: 3_000.0,
        ..EncoderDescriptor::default()
    });
    let params = EncoderParams::bare("probe");
    assert_eq!(plugin.mask(&params).ok(), Some(generic_mask(3_000.0)));
    let declared = PluginEncoder(EncoderDescriptor {
        mask: Some(land_mobile_mask(12_500.0)),
        ..plugin.0
    });
    assert_eq!(
        declared.mask(&params).ok(),
        Some(land_mobile_mask(12_500.0))
    );
}

#[test]
fn typed_encoder_settings_are_checked_against_the_form_and_the_wire() {
    let within =
        |width_hz| crate::encoder::settings_within("tone", &ToneParams { width_hz }, tone_form);
    assert!(within(20_000.0).is_ok());
    for width_hz in [50_000.0, f64::NAN] {
        assert!(
            matches!(within(width_hz), Err(EncoderError::Settings { .. })),
            "{width_hz}"
        );
    }
}

#[test]
fn a_measured_width_lands_on_the_narrowest_offered_width_that_holds_it() {
    let widths = [12_500.0, 25_000.0];
    assert_eq!(crate::fitting_width(&widths, 9_000.0), 12_500.0);
    assert_eq!(crate::fitting_width(&widths, 12_500.0), 12_500.0);
    assert_eq!(crate::fitting_width(&widths, 15_600.0), 25_000.0);
    assert_eq!(crate::fitting_width(&widths, 40_000.0), 25_000.0);
}

#[test]
fn a_native_decoder_refuses_another_decoders_settings() {
    installed();
    let registry = registry();
    let decoder = registry.decoder("tone").expect("tone is built in");
    let other = ChannelParams::new("other", &ToneParams::default()).expect("settings");
    assert!(matches!(
        decoder.layout(&other),
        Err(ChannelError::InvalidSettings(_))
    ));
}

#[test]
fn create_opens_a_built_in_at_its_rate_only() {
    installed();
    let settings = ChannelSettings::new(0.0, tone(1_000.0));
    assert!(create(ChannelCtx::at(48_000.0), &settings).is_ok());
    assert!(matches!(
        create(ChannelCtx::at(96_000.0), &settings),
        Err(ChannelError::InvalidSettings(_))
    ));
}

#[test]
fn a_native_decoder_hands_back_the_settings_it_settled() {
    let decoder = Native::<ToneParams>::new::<WideTone>(|_| (0.0, 0.0))
        .settle(|p| p.width_hz = p.width_hz.max(1_000.0));
    let settled = decoder.normalize(&tone(10.0)).expect("settles");
    assert_eq!(settled, tone(1_000.0));
    assert_eq!(decoder.normalize(&settled).expect("holds"), settled);
}

#[test]
fn a_decoder_declares_the_recipes_its_fixtures_are_written_from() {
    installed();
    let stems: Vec<_> = recipes().iter().map(|recipe| recipe.stem).collect();
    assert_eq!(stems, ["tone_48k"]);
    assert_eq!(recipe("tone_48k").map(|recipe| recipe.rate), Some(48_000.0));
    assert!(recipe("missing").is_none());
}

#[test]
fn an_unknown_type_occupies_nothing_and_opens_nothing() {
    installed();
    let params = ChannelParams::new("nowhere", &ToneParams::default()).expect("settings");
    assert_eq!(occupied_band(&params), (0.0, 0.0));
    assert!(descriptor("nowhere").is_none());
    assert!(matches!(
        create(ChannelCtx::at(0.0), &ChannelSettings::new(0.0, params)),
        Err(ChannelError::UnknownType(_))
    ));
}

#[test]
fn a_plugin_may_not_take_a_built_in_or_a_taken_type() {
    installed();
    assert!(matches!(
        plugin_refusal("tone", &[]),
        Some(ChannelError::BuiltIn(id)) if id == "tone"
    ));
    assert!(matches!(
        plugin_refusal("twin", &["twin"]),
        Some(ChannelError::LoadedTwice(id)) if id == "twin"
    ));
    assert!(plugin_refusal("twin", &["other"]).is_none());
}

#[test]
fn a_clashing_decoder_set_installs_nothing() {
    installed();
    for refused in [
        vec![plugin("clash_ok"), plugin("tone")],
        vec![plugin("clash_twin"), plugin("clash_twin")],
    ] {
        assert!(install_plugins(refused).is_err());
    }
    let current = registry();
    assert!(current.find("clash_ok").is_none());
    assert!(current.find("clash_twin").is_none());
    assert!(current.find("tone").is_some());
}

#[test]
fn an_encoder_refuses_another_encoders_settings_and_an_audio_one_composes_nothing() {
    installed();
    let tone = encoder("tone").expect("tone encodes");
    assert!(matches!(
        tone.open(&EncoderParams::bare("am")),
        Err(EncoderError::WrongType { got, .. }) if got == "am"
    ));
    assert!(matches!(
        tone.compose(&serde_json::json!({})),
        Err(EncoderError::NoMessages(id)) if id == "tone"
    ));
    assert!(matches!(
        encoder("nowhere"),
        Err(EncoderError::Unknown(id)) if id == "nowhere"
    ));
}

#[test]
fn a_clashing_encoder_set_installs_nothing() {
    installed();
    assert!(matches!(
        encoder_refusal("tone", &[]),
        Some(EncoderError::BuiltIn(id)) if id == "tone"
    ));
    for refused in [
        vec![plugin_encoder("clash_ok"), plugin_encoder("tone")],
        vec![plugin_encoder("clash_twin"), plugin_encoder("clash_twin")],
    ] {
        assert!(install_encoders(refused).is_err());
    }
    let current = encoder_registry();
    assert!(current.find("clash_ok").is_none());
    assert!(current.find("clash_twin").is_none());
    assert!(current.find("tone").is_some());
}

#[test]
fn outputs_start_watched_and_a_reset_keeps_the_watch() {
    let mut out = ChannelOutputs::default();
    assert!(out.video_wanted());
    out.set_video_wanted(false);
    out.reset();
    assert!(!out.video_wanted());
}

#[test]
fn a_tally_saturates_instead_of_wrapping() {
    let mut tally = Tally::new(u32::MAX - 1, 3);
    tally.reject(5);
    tally.skip(u32::MAX);
    assert_eq!(tally, Tally::new(u32::MAX, u32::MAX));
    tally += Tally::new(1, 1);
    assert_eq!(tally, Tally::new(u32::MAX, u32::MAX));
}

#[test]
fn booking_a_part_empties_its_count_so_nothing_books_twice() {
    let mut pending = Tally::new(2, 1);
    let mut out = ChannelOutputs::default();
    out.book(&mut pending);
    out.book(&mut pending);
    assert_eq!(out.losses(), Tally::new(2, 1));
    assert!(pending.is_empty());
}

#[test]
fn a_running_count_books_only_its_growth_and_never_less_than_nothing() {
    let mut out = ChannelOutputs::default();
    out.reject_growth(7, 10);
    out.reject_growth(10, 4);
    assert_eq!(out.losses(), Tally::new(3, 0));
}

#[test]
fn reset_forgets_the_losses_of_the_last_block() {
    let mut out = ChannelOutputs::default();
    out.reject(2);
    out.losses_mut().skip(1);
    assert_eq!(out.losses(), Tally::new(2, 1));
    out.reset();
    assert_eq!(out.losses(), Tally::default());
}

fn note(text: &str) -> DecoderEvent {
    DecoderEvent::tagged(sdrmm_wire::EventKind::new("note"), &text)
}

fn drawn(lines: u16) -> DecodedImage {
    DecodedImage {
        source: "probe".into(),
        mode: "Test".to_owned(),
        complete: false,
        lines,
        picture: VideoPicture::grey(1, lines, &vec![7; usize::from(lines)]),
    }
}

/// Outputs holding what a retune handed out: an event, a picture and a reject.
fn handed_out() -> ChannelOutputs {
    let mut out = ChannelOutputs::default();
    out.events.push(note("cut short"));
    out.publish(drawn(2));
    out.reject(1);
    out
}

#[test]
fn a_lost_block_takes_only_what_it_wrote() {
    let mut out = handed_out();
    let mark = out.mark();
    out.audio_pcm.extend([0.5; 8]);
    out.audio_rate = AUDIO_RATE;
    out.audio_slot = Some(1);
    out.events.push(note("half read"));
    out.publish(drawn(3));
    out.frame(VideoPicture::grey(1, 1, &[1]));
    out.status = Some(ChannelStatus::default());
    out.symbols.symbols.push(1.0);
    out.reject(4);
    out.skip(2);

    out.rewind(&mark);
    assert!(out.audio_pcm.is_empty());
    assert_eq!(out.audio_rate, 0);
    assert_eq!(out.audio_slot, None);
    assert_eq!(out.events, [note("cut short")]);
    assert_eq!(out.images(), [drawn(2)]);
    assert!(out.video().is_empty());
    assert!(out.status.is_none());
    assert!(out.symbols.symbols.is_empty());
    assert_eq!(out.losses(), Tally::new(1, 0));
}

#[test]
fn what_a_channel_leaves_goes_to_the_one_that_takes_over() {
    let mut old = handed_out();
    old.audio_pcm.extend([0.5; 8]);
    old.status = Some(ChannelStatus::default());
    let mut next = ChannelOutputs::default();
    next.skip(1);

    old.leave_to(&mut next);
    assert_eq!(next.events, [note("cut short")]);
    assert_eq!(next.images(), [drawn(2)]);
    assert_eq!(next.losses(), Tally::new(1, 1));
    assert!(next.audio_pcm.is_empty(), "audio is the old channel's");
    assert!(next.status.is_none(), "so is its status");
    assert!(old.events.is_empty() && old.images().is_empty());
    assert_eq!(old.losses(), Tally::default(), "nothing is booked twice");
}

#[test]
fn a_context_holds_room_for_its_largest_block_at_any_rate() {
    let ctx = ChannelCtx {
        input_rate: 48_000.0,
        largest_block: 480,
    };
    assert!(ctx.block::<f32>().capacity() >= 480);
    assert_eq!(ctx.largest_block_at(8_000.0), 81);
    assert!(ctx.block_at::<f32>(96_000.0).capacity() >= 960);
    assert_eq!(ChannelCtx::at(48_000.0).largest_block_at(8_000.0), 0);
    assert_eq!(ChannelCtx::at(48_000.0).block::<f32>().capacity(), 0);
}
