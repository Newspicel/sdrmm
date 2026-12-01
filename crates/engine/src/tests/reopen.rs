use std::sync::{Arc, atomic::AtomicU64};

use sdrmm_decoder::{
    Channel, ChannelCtx, ChannelError, ChannelLayout, ChannelOutputs, Decoder, install_plugins,
};
use sdrmm_wire::{ChannelDescriptor, FilterSpec};

use super::*;

const PROBE: &str = "reload_probe";
const PROBE_RATE_HZ: f64 = 48_000.0;

/// Blocks each probe version has processed, so a test sees which one runs.
static PROCESSED: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

fn processed(version: usize) -> u64 {
    PROCESSED[version].load(Ordering::Relaxed)
}

struct ProbeRx(usize);

impl Channel for ProbeRx {
    fn apply(
        &mut self,
        _settings: ChannelSettings,
        _out: &mut ChannelOutputs,
    ) -> Result<(), ChannelError> {
        Ok(())
    }

    fn process(&mut self, _iq: &[Complex<f32>], _out: &mut ChannelOutputs) {
        PROCESSED[self.0].fetch_add(1, Ordering::Relaxed);
    }
}

/// A decoder standing in for one build of a plugin; `broken` builds refuse to open, and a
/// build shapes `width_hz` down to its `widest_hz`.
struct Probe {
    version: usize,
    broken: bool,
    widest_hz: f64,
    descriptor: ChannelDescriptor,
}

fn probe(version: usize, broken: bool) -> Arc<dyn Decoder> {
    capped(version, broken, f64::INFINITY)
}

fn capped(version: usize, broken: bool, widest_hz: f64) -> Arc<dyn Decoder> {
    Arc::new(Probe {
        version,
        broken,
        widest_hz,
        descriptor: ChannelDescriptor {
            type_id: PROBE.to_owned(),
            name: "Probe".to_owned(),
            bandwidth_hz: 10_000.0,
            input_rate_hz: PROBE_RATE_HZ,
            has_audio: false,
            ..ChannelDescriptor::default()
        },
    })
}

impl Decoder for Probe {
    fn descriptor(&self) -> &ChannelDescriptor {
        &self.descriptor
    }

    fn open(
        &self,
        _ctx: ChannelCtx,
        _settings: &ChannelSettings,
    ) -> Result<Box<dyn Channel>, ChannelError> {
        if self.broken {
            return Err(ChannelError::InvalidSettings("broken build".to_owned()));
        }
        Ok(Box::new(ProbeRx(self.version)))
    }

    fn layout(&self, _params: &ChannelParams) -> Result<ChannelLayout, ChannelError> {
        Ok(ChannelLayout {
            input_rate_hz: PROBE_RATE_HZ,
            band: (-5_000.0, 5_000.0),
            audio_channels: 1,
        })
    }

    fn filter(&self, _params: &ChannelParams) -> Result<FilterSpec, ChannelError> {
        Ok(FilterSpec::Passthrough)
    }

    fn normalize(&self, params: &ChannelParams) -> Result<ChannelParams, ChannelError> {
        let mut shaped = ChannelParams::holding(PROBE, params.settings.clone());
        if let Some(width_hz) = shaped
            .settings
            .get("width_hz")
            .and_then(serde_json::Value::as_f64)
        {
            shaped.settings["width_hz"] = width_hz.min(self.widest_hz).into();
        }
        Ok(shaped)
    }
}

/// One test at a time swaps the plugins, which every engine shares.
static PLUGINS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn probe_settings() -> ChannelSettings {
    ChannelSettings {
        frequency_hz: TEST_CENTER_HZ,
        squelch: sdrmm_wire::Squelch::Off,
        params: ChannelParams::bare(PROBE),
        blanker: Default::default(),
        if_filter: Default::default(),
    }
}

async fn runs(version: usize) {
    let since = processed(version);
    let deadline = Instant::now() + Duration::from_secs(5);
    while processed(version) == since {
        assert!(Instant::now() < deadline, "probe {version} never ran");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn a_replaced_decoder_reopens_its_running_channels_in_place() {
    let _plugins = PLUGINS.lock().await;
    install_plugins(vec![probe(1, false)]).expect("probe installs");
    let engine = virtual_engine();
    let ds = engine.create_device_set("virtual:band").unwrap();
    let ch = engine.add_channel(ds, 0, probe_settings()).unwrap();
    runs(1).await;

    let replaced = install_plugins(vec![probe(2, false)]).expect("probe installs");
    assert_eq!(replaced, [PROBE]);
    assert!(engine.reopen_decoders(&replaced).is_empty());
    runs(2).await;
    let channels = &engine.snapshot().device_sets[0].channels;
    assert_eq!(channels.len(), 1);
    assert_eq!(
        (channels[0].id, &channels[0].settings),
        (ch, &probe_settings())
    );

    let mut events = engine.subscribe_events();
    let replaced = install_plugins(vec![probe(3, true)]).expect("probe installs");
    let errors = engine.reopen_decoders(&replaced);
    assert_eq!(errors.len(), 1, "{errors:?}");
    runs(2).await;
    assert_eq!(engine.snapshot().device_sets[0].channels.len(), 1);
    let refused = tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if let Ok(ServerEvent::Error { message }) = events.recv().await {
                return message;
            }
        }
    })
    .await
    .expect("the failed reopen is reported");
    assert!(refused.contains("broken build"), "{refused}");

    install_plugins(Vec::new()).expect("probe leaves");
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn a_replaced_decoder_shapes_again_what_was_asked() {
    let _plugins = PLUGINS.lock().await;
    install_plugins(vec![capped(0, false, 1_000.0)]).expect("probe installs");
    let engine = virtual_engine();
    let ds = engine.create_device_set("virtual:band").unwrap();
    let asked = serde_json::json!({ "width_hz": 5_000.0 });
    let settings = ChannelSettings {
        params: ChannelParams::holding(PROBE, asked.clone()),
        ..probe_settings()
    };
    engine.add_channel(ds, 0, settings).unwrap();
    let held = || {
        engine.snapshot().device_sets[0].channels[0]
            .settings
            .params
            .clone()
    };
    assert_eq!(held().settings["width_hz"], 1_000.0);
    assert_eq!(held().asked, Some(asked.clone()));

    let replaced = install_plugins(vec![capped(0, false, 2_000.0)]).expect("probe installs");
    assert!(engine.reopen_decoders(&replaced).is_empty());
    assert_eq!(held().settings["width_hz"], 2_000.0);
    assert_eq!(held().asked, Some(asked.clone()));

    let replaced = install_plugins(vec![capped(0, true, 3_000.0)]).expect("probe installs");
    assert_eq!(engine.reopen_decoders(&replaced).len(), 1);
    assert_eq!(
        held().settings["width_hz"],
        2_000.0,
        "a channel left on its old decoder shows another's shaping"
    );

    let replaced = install_plugins(vec![probe(0, false)]).expect("probe installs");
    assert!(engine.reopen_decoders(&replaced).is_empty());
    assert_eq!(held(), ChannelParams::holding(PROBE, asked));

    install_plugins(Vec::new()).expect("probe leaves");
    engine.remove_device_set(ds).unwrap();
}
