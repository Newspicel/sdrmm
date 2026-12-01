//! Every site that arms a take rolls it back whole when its commit is refused: the refusal
//! returns in time, the writer has ended and no file of the take is left.

use std::{
    path::PathBuf,
    sync::{Arc, Weak},
};

use super::*;
use crate::{armed::Refused, encoders::EncoderSpec, recording::ArmedTake};

const DEADLINE: Duration = Duration::from_secs(10);

/// A site that arms a take, by name.
type Site = (&'static str, fn(&Arc<Engine>) -> Refusal);

/// What one site's refused commit left behind.
struct Refusal {
    refused: bool,
    writer_gone: bool,
    files: Vec<PathBuf>,
    kept: Vec<PathBuf>,
}

fn gone<S>(counters: &Weak<S>) -> bool {
    counters.strong_count() == 0
}

fn counters<T, S>(armed: &ArmedTake<T, S>) -> Weak<S> {
    Arc::downgrade(&armed.take().shared)
}

fn take_files<T, S>(armed: &ArmedTake<T, S>) -> Vec<PathBuf> {
    let path = &armed.take().path;
    if path.extension().is_some_and(|ext| ext == "wav") {
        vec![path.clone()]
    } else {
        sdrmm_recorder::take_files(path).into()
    }
}

fn refused<R>(result: &Result<R, Refused>) -> bool {
    matches!(result, Err(Refused::Moved | Refused::Error(_)))
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(files_under(&path));
        } else {
            found.push(path);
        }
    }
    found.sort();
    found
}

fn iq(engine: &Arc<Engine>) -> Refusal {
    let ds = engine.create_device_set("virtual:band").expect("radio");
    let armed = engine.arm_recording(ds, 0).expect("armed");
    let (watch, files) = (counters(&armed.take), take_files(&armed.take));
    engine.remove_device_set(ds).expect("radio gone");
    Refusal {
        refused: refused(&engine.commit_recording(ds, None, armed)),
        writer_gone: gone(&watch),
        files,
        kept: Vec::new(),
    }
}

fn channel_baseband(engine: &Arc<Engine>) -> Refusal {
    let ds = engine.create_device_set("virtual:band").expect("radio");
    let ch = engine
        .add_channel(ds, 0, nfm_settings(120_000.0))
        .expect("channel");
    let armed = engine.arm_channel_baseband(ds, ch).expect("armed");
    let (watch, files) = (counters(&armed.take), take_files(&armed.take));
    engine.remove_device_set(ds).expect("radio gone");
    Refusal {
        refused: refused(&engine.commit_channel_baseband(ds, ch, armed)),
        writer_gone: gone(&watch),
        files,
        kept: Vec::new(),
    }
}

fn channel_audio(engine: &Arc<Engine>) -> Refusal {
    let ds = engine.create_device_set("virtual:band").expect("radio");
    let ch = engine
        .add_channel(ds, 0, nfm_settings(120_000.0))
        .expect("channel");
    let route = sdrmm_wire::AudioRoute::channel(ds, ch);
    let take = AudioTake {
        node: "rec".to_owned(),
        channel: ch,
    };
    let armed = engine
        .arm_audio(&take, (ds, ch), &route, false)
        .expect("armed");
    let (watch, files) = (counters(&armed.take), take_files(&armed.take));
    engine.remove_device_set(ds).expect("radio gone");
    Refusal {
        refused: refused(&engine.commit_audio(&take, ds, &route, armed)),
        writer_gone: gone(&watch),
        files,
        kept: Vec::new(),
    }
}

fn voice(engine: &Arc<Engine>) -> Refusal {
    let armed = engine
        .arm_voice_recording("rec", "mic", false)
        .expect("armed");
    let winner = engine
        .arm_voice_recording("rec", "mic", false)
        .expect("armed");
    let kept = winner.take().path.clone();
    let (watch, files) = (counters(&armed), take_files(&armed));
    engine
        .commit_voice_recording("rec", "mic", winner)
        .expect("the first commit holds");
    let refusal = engine.commit_voice_recording("rec", "mic", armed);
    engine.stop_voice_recording("rec", "mic").expect("stopped");
    Refusal {
        refused: refusal.is_err(),
        writer_gone: gone(&watch),
        files,
        kept: vec![kept],
    }
}

fn encoder(engine: &Arc<Engine>) -> Refusal {
    let spec = EncoderSpec {
        params: sdrmm_decoder::encoder::EncoderParams::bare("nfm"),
        audio: sdrmm_wire::AudioProcessing::default(),
    };
    engine.run_encoder("enc", &spec).expect("encoder");
    let armed = engine.arm_encoder_recording("enc").expect("armed");
    let (watch, files) = (counters(&armed), take_files(&armed));
    engine.retain_encoders(&HashSet::new());
    Refusal {
        refused: refused(&engine.commit_encoder_recording("enc", armed)),
        writer_gone: gone(&watch),
        files,
        kept: Vec::new(),
    }
}

fn time_machine(engine: &Arc<Engine>) -> Refusal {
    let ds = engine.create_device_set("virtual:band").expect("radio");
    let armed = engine.arm_time_machine(ds, 0, 1).expect("armed");
    let watch = Arc::downgrade(armed.handle.shared());
    engine.remove_device_set(ds).expect("radio gone");
    Refusal {
        refused: refused(&engine.commit_time_machine(ds, "tm", armed)),
        writer_gone: gone(&watch),
        files: Vec::new(),
        kept: Vec::new(),
    }
}

fn array(engine: &Arc<Engine>) -> Refusal {
    let ds = engine.create_device_set("virtual:kraken5").expect("radio");
    let spec = crate::ArraySpec {
        node: "array".to_owned(),
        lanes: (0..5)
            .map(|stream| {
                Some(crate::LaneRef {
                    device_set: ds,
                    stream,
                })
            })
            .collect(),
        settings: sdrmm_wire::ArrayNode {
            geometry: sdrmm_wire::ArrayGeometry::Uca {
                radius_m: 0.2939,
                first_deg: 0.0,
                winding: sdrmm_wire::Winding::Clockwise,
            },
            ..sdrmm_wire::ArrayNode::default()
        },
        tune: None,
        warm: None,
    };
    engine.apply_array(spec).expect("array");
    let request = sdrmm_wire::ArrayRecordingRequest { name: None };
    let armed = engine
        .arm_array_recording("array", &request)
        .expect("armed");
    let watch = counters(&armed);
    let files =
        sdrmm_recorder::take_files(&sdrmm_recorder::lane_stem(&armed.take().path, 0)).into();
    engine.remove_array("array").expect("array gone");
    let refusal = engine.commit_array_recording("array", armed);
    engine.remove_device_set(ds).expect("radio gone");
    Refusal {
        refused: refused(&refusal),
        writer_gone: gone(&watch),
        files,
        kept: Vec::new(),
    }
}

#[test]
fn a_refused_commit_rolls_back_every_armed_take() {
    let sites: [Site; 7] = [
        ("iq", iq),
        ("channel baseband", channel_baseband),
        ("channel audio", channel_audio),
        ("voice", voice),
        ("encoder", encoder),
        ("time machine", time_machine),
        ("array", array),
    ];
    for (site, run) in sites {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let engine = recording_engine(dir.path());
        let (done, outcome) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = done.send(run(&engine));
        });
        let refusal = outcome
            .recv_timeout(DEADLINE)
            .unwrap_or_else(|_| panic!("{site}: the refused commit hung"));
        assert!(refusal.refused, "{site}: the commit was not refused");
        assert!(refusal.writer_gone, "{site}: the writer outlived its take");
        for file in &refusal.files {
            assert!(!file.exists(), "{site}: {} was left", file.display());
        }
        assert_eq!(
            files_under(dir.path()),
            refusal.kept,
            "{site}: the recordings dir holds more than the committed takes"
        );
    }
}
