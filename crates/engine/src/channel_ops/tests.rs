use sdrmm_channels::{LoraBandwidth, LoraParams};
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
