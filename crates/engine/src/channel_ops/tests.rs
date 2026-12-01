use sdrmm_channels::{
    AtvColor, AtvParams, Fst4Params, Fst4Period, LoraBandwidth, LoraParams, WsjtParams,
};
use sdrmm_device::DeviceRegistry;
use sdrmm_device_virtual::VirtualDriver;
use sdrmm_wire::{ChannelParams, ChannelSettings, DeviceSettings, Tuning};

use crate::{Engine, VIRTUAL_PRIORITY};

fn lora(bandwidth: LoraBandwidth) -> ChannelSettings {
    let params = LoraParams {
        bandwidth,
        ..LoraParams::default()
    };
    ChannelSettings::new(
        100e6,
        ChannelParams::new("lora", &params).expect("lora settings"),
    )
}

fn held(engine: &Engine, ch: u32) -> ChannelParams {
    engine.snapshot().device_sets[0]
        .channels
        .iter()
        .find(|channel| channel.id == ch)
        .expect("the channel")
        .settings
        .params
        .clone()
}

fn at(params: ChannelParams) -> ChannelSettings {
    ChannelSettings::new(100e6, params)
}

#[tokio::test]
async fn a_channel_holds_the_settings_its_decoder_shaped() {
    let mut registry = DeviceRegistry::new();
    registry.register(VIRTUAL_PRIORITY, Box::new(VirtualDriver::new()));
    let engine = Engine::with_registry(registry, None);
    let ds = engine
        .create_device_set("virtual:band")
        .expect("device set");

    let close = WsjtParams {
        audio_low_hz: 1_000.0,
        audio_high_hz: 1_000.0,
        ..WsjtParams::default()
    };
    let ft8 = engine
        .add_channel(ds, 0, at(ChannelParams::new("ft8", &close).expect("ft8")))
        .expect("ft8 opens");
    let shown: WsjtParams = held(&engine, ft8).parse().expect("ft8 settings");
    assert_eq!(
        (shown.audio_low_hz, shown.audio_high_hz),
        (1_000.0, 1_050.0)
    );

    let fst4 = engine
        .add_channel(
            ds,
            0,
            at(ChannelParams::of(&Fst4Params::default()).expect("fst4")),
        )
        .expect("fst4 opens");
    let long = Fst4Params {
        period: Fst4Period::S300,
        ..Fst4Params::default()
    };
    engine
        .patch_channel(ds, fst4, at(ChannelParams::of(&long).expect("fst4")))
        .expect("a long period");
    let shown: Fst4Params = held(&engine, fst4).parse().expect("fst4 settings");
    assert_eq!(
        (shown.audio_low_hz, shown.audio_high_hz),
        (1_010.0, 2_190.0)
    );

    let narrow = AtvParams {
        rate_hz: 2_400_000.0,
        color: AtvColor::Pal,
        sound_subcarrier_hz: Some(6_000_000.0),
        ..AtvParams::default()
    };
    let atv = engine
        .add_channel(ds, 0, at(ChannelParams::new("atv", &narrow).expect("atv")))
        .expect("atv opens");
    let shown: AtvParams = held(&engine, atv).parse().expect("atv settings");
    assert_eq!(shown.color, AtvColor::Monochrome);
    assert_eq!(shown.sound_subcarrier_hz, None);
    engine.remove_device_set(ds).expect("remove device set");
}

#[tokio::test]
async fn a_shaped_setting_comes_back_once_the_decoder_takes_it() {
    let mut registry = DeviceRegistry::new();
    registry.register(VIRTUAL_PRIORITY, Box::new(VirtualDriver::new()));
    let engine = Engine::with_registry(registry, None);
    let ds = engine
        .create_device_set("virtual:band")
        .expect("device set");

    let asked = Fst4Params::default();
    let fst4 = engine
        .add_channel(ds, 0, at(ChannelParams::of(&asked).expect("fst4")))
        .expect("fst4 opens");
    let period = |period: Fst4Period| {
        let shown: Fst4Params = held(&engine, fst4).parse().expect("fst4 settings");
        let edit = Fst4Params { period, ..shown };
        engine
            .patch_channel(ds, fst4, at(ChannelParams::of(&edit).expect("fst4")))
            .expect("a period");
        held(&engine, fst4)
    };
    let long = period(Fst4Period::S300);
    assert_eq!(
        long.asked.as_ref().map(|asked| &asked["audio_high_hz"]),
        Some(&serde_json::json!(asked.audio_high_hz))
    );
    let short = period(Fst4Period::S60);
    assert_eq!(short, ChannelParams::of(&asked).expect("fst4"));

    let narrow = AtvParams {
        rate_hz: 2_400_000.0,
        color: AtvColor::Pal,
        sound_subcarrier_hz: Some(6_000_000.0),
        ..AtvParams::default()
    };
    let atv = engine
        .add_channel(ds, 0, at(ChannelParams::new("atv", &narrow).expect("atv")))
        .expect("atv opens");
    let shown: AtvParams = held(&engine, atv).parse().expect("atv settings");
    let wide = AtvParams {
        rate_hz: 20_000_000.0,
        ..shown
    };
    engine
        .patch_channel(ds, atv, at(ChannelParams::new("atv", &wide).expect("atv")))
        .expect("a wider channel");
    let shown: AtvParams = held(&engine, atv).parse().expect("atv settings");
    assert_eq!(shown.color, AtvColor::Pal);
    assert_eq!(shown.sound_subcarrier_hz, Some(6_000_000.0));
    assert_eq!(held(&engine, atv).asked, None);
    engine.remove_device_set(ds).expect("remove device set");
}

#[tokio::test]
async fn a_patch_that_moves_the_input_rate_finishes_the_baseband_recording() {
    let dir = tempfile::TempDir::new().expect("temp dir");
    let mut registry = DeviceRegistry::new();
    registry.register(VIRTUAL_PRIORITY, Box::new(VirtualDriver::new()));
    let engine = Engine::with_registry(registry, Some(dir.path().to_path_buf()));
    let ds = engine
        .create_device_set("virtual:band")
        .expect("device set");
    engine
        .patch_device(
            ds,
            DeviceSettings {
                tuning: Some(Tuning::Manual),
                ..DeviceSettings::default()
            },
        )
        .expect("hold the radio where it is");
    let ch = engine
        .add_channel(ds, 0, lora(LoraBandwidth::Khz125))
        .expect("channel");
    engine
        .start_channel_baseband_recording(ds, ch)
        .expect("recording");

    engine
        .patch_channel(ds, ch, lora(LoraBandwidth::Khz250))
        .expect("patch");
    assert!(
        engine.snapshot().device_sets[0].channels[0]
            .baseband_recording
            .is_none(),
        "a recording opened at the old rate kept going at the new one"
    );
    assert!(engine.stop_channel_baseband_recording(ds, ch).is_err());
    engine.remove_device_set(ds).expect("remove device set");
}
