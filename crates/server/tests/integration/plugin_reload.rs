use std::sync::Arc;

use sdrmm_decoder::{Channel, ChannelCtx, ChannelError, ChannelLayout, Decoder, install_plugins};
use sdrmm_server::Store;
use sdrmm_wire::{ChannelDescriptor, ChannelParams, ChannelSettings, FilterSpec, WorkspaceState};
use serde_json::{Value, json};

const PROBE: &str = "shape_probe";

/// One build of a plugin decoder, which shapes `width_hz` down to its `widest_hz`. Every
/// build declares the same descriptor.
struct Probe {
    build: &'static str,
    widest_hz: f64,
    descriptor: ChannelDescriptor,
}

fn probe(build: &'static str, widest_hz: f64) -> Arc<dyn Decoder> {
    Arc::new(Probe {
        build,
        widest_hz,
        descriptor: ChannelDescriptor {
            type_id: PROBE.to_owned(),
            name: "Probe".to_owned(),
            input_rate_hz: 48_000.0,
            ..ChannelDescriptor::default()
        },
    })
}

impl Decoder for Probe {
    fn descriptor(&self) -> &ChannelDescriptor {
        &self.descriptor
    }

    fn open(&self, _: ChannelCtx, _: &ChannelSettings) -> Result<Box<dyn Channel>, ChannelError> {
        Err(ChannelError::Refused("the probe opens nothing"))
    }

    fn layout(&self, _: &ChannelParams) -> Result<ChannelLayout, ChannelError> {
        Ok(ChannelLayout {
            input_rate_hz: self.descriptor.input_rate_hz,
            band: (-5_000.0, 5_000.0),
            audio_channels: 1,
        })
    }

    fn filter(&self, _: &ChannelParams) -> Result<FilterSpec, ChannelError> {
        Ok(FilterSpec::Passthrough)
    }

    fn normalize(&self, params: &ChannelParams) -> Result<ChannelParams, ChannelError> {
        let mut shaped = ChannelParams::holding(PROBE, params.settings.clone());
        if let Some(width_hz) = shaped.settings.get("width_hz").and_then(Value::as_f64) {
            shaped.settings["width_hz"] = width_hz.min(self.widest_hz).into();
        }
        Ok(shaped)
    }

    fn build(&self) -> Option<&str> {
        Some(self.build)
    }
}

#[test]
fn a_reloaded_decoder_shapes_stored_settings_again() {
    install_plugins(vec![probe("one", 1_000.0)]).expect("probe installs");
    let store = Store::open(None).expect("store");
    let id = store
        .active_workspace_id()
        .expect("active")
        .expect("seeded");
    let asked = json!({ "width_hz": 5_000.0 });
    let mut state = WorkspaceState::new();
    let params = ChannelParams::holding(PROBE, asked.clone());
    state.put_channel("held", ChannelSettings::new(1.0, params));
    store.put_workspace_state(id, &state).expect("writes");
    let held = |store: &Store, id: i64| {
        let state = store.workspace_state(id).expect("reads");
        let held = state.channel("held").expect("the channel is kept");
        held.settings.params.clone()
    };
    assert_eq!(held(&store, id).settings["width_hz"], 1_000.0);
    assert_eq!(held(&store, id).asked, Some(asked.clone()));

    install_plugins(vec![probe("two", 2_000.0)]).expect("probe installs");
    assert_eq!(
        held(&store, id).settings["width_hz"],
        2_000.0,
        "a channel no radio carries shows the old build's shaping"
    );
    assert_eq!(held(&store, id).asked, Some(asked.clone()));

    install_plugins(vec![probe("three", f64::INFINITY)]).expect("probe installs");
    assert_eq!(held(&store, id), ChannelParams::holding(PROBE, asked));
    install_plugins(Vec::new()).expect("probe leaves");
}
