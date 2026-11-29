use super::*;

#[tokio::test]
async fn missing_call_audio_is_refused() {
    let app = test_router();
    let (status, body) = request(app, "GET", "/api/calls/99/audio", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    serde_json::from_slice::<ApiError>(&body).expect("ApiError body");
}

#[tokio::test]
async fn a_plain_dmr_channel_wired_to_a_log_records_calls_with_clips() {
    const RATE: f64 = 240_000.0;
    let dir = tempfile::TempDir::new().expect("temp dir");
    let stem = dir.path().join("dmr");
    let spoken = sdrmm_channels::synth::dmr::Call::default();
    let one = sdrmm_channels::synth::dmr::transmission(&spoken, RATE);
    let mut iq = Vec::new();
    for _ in 0..6 {
        iq.extend_from_slice(&one);
    }
    let floor = RATE as usize * 2;
    if iq.len() < floor {
        iq.extend(sdrmm_modem::synth::silence(floor - iq.len()));
    }
    let mut writer =
        sdrmm_recorder::SigmfWriter::create(&stem, RATE, 145_000_000.0, "conventional dmr fixture")
            .expect("create fixture");
    writer.write_block(&iq).expect("write fixture");
    writer.finalize().expect("finalize fixture");

    let app = recording_router(dir.path());
    let mut snapshot =
        virtual_snapshot(&format!("file:{}", stem.display()), &[("dmr", "dmr", "iq")]);
    snapshot.graph.nodes.push(sdrmm_wire::PatchNode {
        id: "log".to_owned(),
        body: sdrmm_wire::NodeBody::DecoderLog(Default::default()),
        position: sdrmm_wire::Position { x: 0.0, y: 0.0 },
        size: None,
        label: None,
    });
    snapshot.graph.edges.push(sdrmm_wire::PatchEdge {
        from: sdrmm_wire::PortRef {
            node: "dmr".to_owned(),
            port: "events".to_owned(),
        },
        to: sdrmm_wire::PortRef {
            node: "log".to_owned(),
            port: "events".to_owned(),
        },
    });
    let workspace = put_active_workspace(&app, &snapshot).await;
    let mut settings = sdrmm_decoder::default_settings("dmr").expect("dmr is built in");
    settings.frequency_hz = 145_000_000.0;
    let (status, _) = request(
        app.clone(),
        "PATCH",
        "/api/workspaces/active/nodes/dmr/channel",
        Some(&serde_json::json!({"settings": settings}).to_string()),
    )
    .await;
    assert_eq!(status, 204);
    assert_eq!(apply(&app, workspace).await.created, 1);

    let recorded = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let (status, body) = request(
                app.clone(),
                "GET",
                "/api/decoderlog?sink=log&kind=call",
                None,
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            let listed: sdrmm_wire::DecoderLogResponse =
                serde_json::from_slice(&body).expect("json");
            if let Some(call) = listed
                .entries
                .into_iter()
                .next()
                .and_then(|entry| entry.event.read::<sdrmm_wire::VoiceCall>())
            {
                return call;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("a conventional DMR call reaches the call store");

    assert_eq!(recorded.node, "dmr", "the channel node owns the call");
    assert_eq!(recorded.source, Some(spoken.source));
    assert_eq!(recorded.destination, Some(spoken.destination));
    assert_eq!(recorded.group_call, Some(true));
    assert!(!recorded.encrypted);
    let audio = recorded.audio.expect("the call kept its audio");
    let (status, wav) = request(app, "GET", &audio.url, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(&wav[0..4], b"RIFF");
}

#[tokio::test]
async fn image_endpoints_list_captures_and_reject_a_missing_picture() {
    let app = test_router();
    let (status, body) = request(app.clone(), "GET", "/api/images?sink=screen", None).await;
    assert_eq!(status, StatusCode::OK);
    let listed: CapturedImagesResponse = serde_json::from_slice(&body).expect("json");
    assert!(listed.images.is_empty());

    let (status, body) = request(app, "GET", "/api/images/99/png", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    serde_json::from_slice::<ApiError>(&body).expect("ApiError body");
}

fn am_bursts(rate: f64) -> Vec<num_complex::Complex<f32>> {
    let mut seed = 1u32;
    let mut hiss = move || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (f64::from(seed) / f64::from(u32::MAX) - 0.5) * 2e-4
    };
    let mut iq = Vec::new();
    for _ in 0..3 {
        for k in 0..rate as usize * 5 {
            let t = k as f64 / rate;
            let keyed = k < rate as usize * 2;
            let envelope = if keyed {
                0.05 * (1.0 + 0.8 * (std::f64::consts::TAU * 1_000.0 * t).sin())
            } else {
                0.0
            };
            iq.push(num_complex::Complex::new(
                (envelope + hiss()) as f32,
                hiss() as f32,
            ));
        }
    }
    iq
}

fn wire(from: &str, out: &str, to: &str, input: &str) -> sdrmm_wire::PatchEdge {
    sdrmm_wire::PatchEdge {
        from: sdrmm_wire::PortRef {
            node: from.to_owned(),
            port: out.to_owned(),
        },
        to: sdrmm_wire::PortRef {
            node: to.to_owned(),
            port: input.to_owned(),
        },
    }
}

fn plain(id: &str, body: sdrmm_wire::NodeBody) -> sdrmm_wire::PatchNode {
    sdrmm_wire::PatchNode {
        id: id.to_owned(),
        body,
        position: sdrmm_wire::Position { x: 0.0, y: 0.0 },
        size: None,
        label: None,
    }
}

const AM_HZ: f64 = 125_000_000.0;

fn airband_scanner() -> sdrmm_wire::NodeBody {
    sdrmm_wire::NodeBody::Scanner(sdrmm_wire::ScannerNode {
        settings: serde_json::from_value(serde_json::json!({
            "frequencies": [AM_HZ - 50_000.0, AM_HZ, AM_HZ + 50_000.0],
            "margin_db": 12.0,
        }))
        .expect("scan settings"),
        running: false,
    })
}

async fn squelched_am_calls_reach_a_log(scanned: bool) {
    const RATE: f64 = 240_000.0;
    let dir = tempfile::TempDir::new().expect("temp dir");
    let stem = dir.path().join("am");
    let mut writer = sdrmm_recorder::SigmfWriter::create(&stem, RATE, AM_HZ, "airband am fixture")
        .expect("create fixture");
    writer.write_block(&am_bursts(RATE)).expect("write fixture");
    writer.finalize().expect("finalize fixture");

    let app = recording_router(dir.path());
    let mut snapshot = virtual_snapshot(&format!("file:{}", stem.display()), &[("am", "am", "iq")]);
    snapshot.graph.nodes.push(plain(
        "tx",
        sdrmm_wire::NodeBody::default_for(
            sdrmm_wire::NodeKind::parse("transcriber").expect("kind"),
        ),
    ));
    snapshot.graph.nodes.push(plain(
        "log",
        sdrmm_wire::NodeBody::DecoderLog(Default::default()),
    ));
    snapshot
        .graph
        .edges
        .push(wire("am", "events", "tx", "events"));
    snapshot
        .graph
        .edges
        .push(wire("tx", "events", "log", "events"));
    if scanned {
        snapshot.graph.nodes.push(plain("scan", airband_scanner()));
        snapshot
            .graph
            .edges
            .push(wire("device", "iq", "scan", "iq"));
        snapshot
            .graph
            .edges
            .push(wire("scan", "control", "am", "control"));
    }
    let workspace = put_active_workspace(&app, &snapshot).await;
    let mut settings = sdrmm_decoder::default_settings("am").expect("am is built in");
    settings.frequency_hz = AM_HZ;
    settings.squelch = sdrmm_wire::Squelch::Manual { level_db: -50.0 };
    let (status, _) = request(
        app.clone(),
        "PATCH",
        "/api/workspaces/active/nodes/am/channel",
        Some(&serde_json::json!({"settings": settings}).to_string()),
    )
    .await;
    assert_eq!(status, 204);
    apply(&app, workspace).await;
    if scanned {
        let (status, body) = act_on(
            &app,
            "scan",
            serde_json::json!({"action": "scan", "with": "start"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    }

    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let (_, body) = request(
                app.clone(),
                "GET",
                "/api/decoderlog?sink=log&kind=call",
                None,
            )
            .await;
            let listed: sdrmm_wire::DecoderLogResponse =
                serde_json::from_slice(&body).expect("json");
            if !listed.entries.is_empty() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("a squelched AM call reaches the log through the transcriber");
}

#[tokio::test]
async fn a_squelched_am_channel_hands_its_calls_through_a_transcriber_to_a_log() {
    squelched_am_calls_reach_a_log(false).await;
}

#[tokio::test]
async fn a_scanned_am_channel_hands_its_calls_through_a_transcriber_to_a_log() {
    squelched_am_calls_reach_a_log(true).await;
}
