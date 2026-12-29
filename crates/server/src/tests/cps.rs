use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use sdrmm_cps::{CpsError, SerialBackend, SerialLink};
use sdrmm_wire::{
    cps::CpsCodeplugDetail, cps::CpsConvertResponse, cps::CpsGroup, cps::CpsJob, cps::CpsJobState,
    cps::CpsLibraryResponse, cps::CpsPortsResponse, cps::GroupRadioState, cps::IssueScope,
    cps::RadioIdent, cps::RadioModelsResponse,
};

use super::*;

const PORT: &str = "/dev/fixture-anytone";
const MODEL: &str = "anytone-d890uv";

#[derive(Default)]
struct Flash {
    bytes: HashMap<u32, u8>,
    erased: std::collections::HashSet<u32>,
    writes: usize,
}

#[derive(Clone, Default)]
struct EmulatedRadio {
    flash: Arc<Mutex<Flash>>,
}

impl EmulatedRadio {
    fn loaded() -> Self {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/cps/anytone-d890uv.img");
        let raw = std::fs::read(path).expect("the recorded D890UV image");
        let image = sdrmm_cps::Image::from_bytes(&raw).expect("parse");
        let radio = Self::default();
        {
            let mut flash = radio.lock();
            for (addr, data) in image.segments() {
                for (offset, byte) in data.iter().enumerate() {
                    flash.bytes.insert(addr + offset as u32, *byte);
                }
            }
        }
        radio
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Flash> {
        self.flash
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn writes(&self) -> usize {
        self.lock().writes
    }
}

impl SerialBackend for EmulatedRadio {
    fn ports(&self) -> Result<Vec<sdrmm_serial::SerialPortInfo>, String> {
        Ok(vec![sdrmm_serial::SerialPortInfo {
            port_name: PORT.to_owned(),
            port_type: sdrmm_serial::SerialPortType::UsbPort(sdrmm_serial::UsbPortInfo {
                vid: 0x0483,
                pid: 0x5740,
                serial_number: Some("fixture".to_owned()),
                manufacturer: Some("STMicroelectronics".to_owned()),
                product: Some("STM32 Virtual ComPort".to_owned()),
            }),
        }])
    }

    fn open(&self, port: &str, _baud: u32) -> Result<Box<dyn SerialLink>, String> {
        if port != PORT {
            return Err(format!("no radio on {port}"));
        }
        Ok(Box::new(EmulatedLink {
            radio: self.clone(),
            pending: Vec::new(),
        }))
    }
}

struct EmulatedLink {
    radio: EmulatedRadio,
    pending: Vec<u8>,
}

fn checksum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte))
}

impl SerialLink for EmulatedLink {
    fn send(&mut self, data: &[u8]) -> Result<(), CpsError> {
        if data == b"PROGRAM" {
            self.radio.lock().erased.clear();
            self.pending.extend_from_slice(b"QX\x06");
            return Ok(());
        }
        if data == b"END" {
            self.pending.push(0x06);
            return Ok(());
        }
        if data == [0x02] {
            let mut frame = vec![0u8; 16];
            frame[0] = b'I';
            frame[1..7].copy_from_slice(b"D890UV");
            frame[8] = 0x0e;
            frame[9..13].copy_from_slice(b"V100");
            frame[15] = 0x06;
            self.pending.extend_from_slice(&frame);
            return Ok(());
        }
        if data.len() == 6 && data[0] == b'R' {
            let addr = u32::from_be_bytes([data[1], data[2], data[3], data[4]]);
            let flash = self.radio.lock();
            let mut frame = vec![0u8; 24];
            frame[0] = b'W';
            frame[1..5].copy_from_slice(&addr.to_be_bytes());
            frame[5] = 16;
            for offset in 0..16u32 {
                frame[6 + offset as usize] =
                    flash.bytes.get(&(addr + offset)).copied().unwrap_or(0xff);
            }
            frame[22] = checksum(&frame[1..22]);
            frame[23] = 0x06;
            self.pending.extend_from_slice(&frame);
            return Ok(());
        }
        if data.len() == 24 && data[0] == b'W' {
            let addr = u32::from_be_bytes([data[1], data[2], data[3], data[4]]);
            let mut flash = self.radio.lock();
            let unit = addr / 0x4_0000;
            if flash.erased.insert(unit) {
                flash.bytes.retain(|at, _| at / 0x4_0000 != unit);
            }
            for offset in 0..16u32 {
                flash.bytes.insert(addr + offset, data[6 + offset as usize]);
            }
            flash.writes += 1;
            self.pending.push(0x06);
            return Ok(());
        }
        Err(CpsError::Transport(format!(
            "unexpected {} byte frame",
            data.len()
        )))
    }

    fn receive(&mut self, buffer: &mut [u8], _timeout: Duration) -> Result<(), CpsError> {
        if self.pending.len() < buffer.len() {
            return Err(CpsError::Timeout {
                wanted: buffer.len(),
                got: self.pending.len(),
            });
        }
        let rest = self.pending.split_off(buffer.len());
        buffer.copy_from_slice(&self.pending);
        self.pending = rest;
        Ok(())
    }

    fn discard_input(&mut self) -> Result<(), CpsError> {
        self.pending.clear();
        Ok(())
    }

    fn set_control_lines(&mut self, _asserted: bool) -> Result<(), CpsError> {
        Ok(())
    }

    fn set_baud(&mut self, _baud: u32) -> Result<(), CpsError> {
        Ok(())
    }
}

fn radio_router() -> (Router, EmulatedRadio) {
    let radio = EmulatedRadio::loaded();
    let store = Arc::new(Store::open(None).expect("in-memory store"));
    let mut state = state_over(store);
    state.cps = Arc::new(crate::cps::CpsHub::with_backend(Arc::new(radio.clone())));
    let (router, background) = router_with_state(state, &ServerOptions::default());
    background.detach();
    (router, radio)
}

async fn settle(app: &Router, id: u64) -> CpsJob {
    for _ in 0..600 {
        let (status, body) =
            request(app.clone(), "GET", &format!("/api/cps/jobs/{id}"), None).await;
        assert_eq!(status, StatusCode::OK);
        let job: CpsJob = serde_json::from_slice(&body).expect("json");
        if job.state.is_final() {
            return job;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the transfer never finished");
}

#[tokio::test]
async fn the_model_list_names_every_radio_this_build_can_program() {
    let app = test_router();
    let (status, body) = request(app, "GET", "/api/cps/models", None).await;
    assert_eq!(status, StatusCode::OK);
    let models: RadioModelsResponse = serde_json::from_slice(&body).expect("json");
    assert!(models.models.iter().any(|model| model.id == MODEL));
    assert!(models.models.iter().any(|model| model.id == "radtel-rt4d"));
    let anytone = models
        .models
        .iter()
        .find(|model| model.id == MODEL)
        .expect("the D890UV");
    assert!(anytone.needs_explicit_selection);
    assert_eq!(anytone.limits.channels, 4000);
}

#[tokio::test]
async fn port_discovery_offers_the_radio_and_names_the_models_that_could_be_on_it() {
    let (app, _radio) = radio_router();
    let (status, body) = request(app, "GET", "/api/cps/ports", None).await;
    assert_eq!(status, StatusCode::OK);
    let ports: CpsPortsResponse = serde_json::from_slice(&body).expect("json");
    assert_eq!(ports.ports.len(), 1);
    assert_eq!(ports.ports[0].port, PORT);
    assert_eq!(ports.ports[0].candidate_models, vec![MODEL.to_owned()]);
}

#[tokio::test]
async fn identify_reports_what_the_radio_answers() {
    let (app, _radio) = radio_router();
    let (status, body) = request(
        app,
        "POST",
        "/api/cps/identify",
        Some(&format!(r#"{{"model_id":"{MODEL}","port":"{PORT}"}}"#)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let ident: RadioIdent = serde_json::from_slice(&body).expect("json");
    assert_eq!(ident.reported_model, "D890UV");
    assert_eq!(ident.firmware.as_deref(), Some("V100"));
}

#[tokio::test]
async fn a_read_stores_the_codeplug_it_pulled_off_the_radio() {
    let (app, _radio) = radio_router();
    let (status, body) = request(
        app.clone(),
        "POST",
        "/api/cps/read",
        Some(&format!(
            r#"{{"model_id":"{MODEL}","port":"{PORT}","name":"Bench radio"}}"#
        )),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let job: CpsJob = serde_json::from_slice(&body).expect("json");
    let job = settle(&app, job.id).await;
    assert_eq!(job.state, CpsJobState::Done, "{:?}", job.error);
    let codeplug_id = job.codeplug_id.expect("the read stored a codeplug");

    let (status, body) = request(
        app.clone(),
        "GET",
        &format!("/api/cps/codeplugs/{codeplug_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let detail: CpsCodeplugDetail = serde_json::from_slice(&body).expect("json");
    assert_eq!(detail.info.name, "Bench radio");
    assert_eq!(detail.info.counts.channels, 35);
    assert_eq!(detail.codeplug.channels[0].name, "PMR FM 1");
    assert_eq!(detail.codeplug.meta.firmware.as_deref(), Some("V100"));
}

/// The store stays held until the timer that proves the runtime is still turning releases it, so
/// the test never depends on how fast the machine is.
const TICK_AFTER: Duration = Duration::from_millis(50);
const GIVE_UP: Duration = Duration::from_secs(30);

#[tokio::test]
async fn a_write_waits_for_a_busy_store_without_holding_the_runtime() {
    let store = Arc::new(Store::open(None).expect("in-memory store"));
    let mut state = state_over(store.clone());
    state.cps = Arc::new(crate::cps::CpsHub::with_backend(Arc::new(
        EmulatedRadio::default(),
    )));
    let (app, background) = router_with_state(state, &ServerOptions::default());
    background.detach();

    let busy = store.clone();
    let (took_it, held) = std::sync::mpsc::channel();
    let (let_go, release) = std::sync::mpsc::channel();
    let holder = std::thread::spawn(move || {
        let _held = busy.hold();
        took_it.send(()).expect("report the store held");
        release.recv().expect("wait to be let go");
    });
    held.recv()
        .expect("the store is held before the request asks for it");

    let ticked = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let timer = ticked.clone();
    tokio::spawn(async move {
        tokio::time::sleep(TICK_AFTER).await;
        timer.store(true, std::sync::atomic::Ordering::Relaxed);
        let_go.send(()).expect("let the store go");
    });

    let answered = tokio::time::timeout(
        GIVE_UP,
        request(
            app,
            "POST",
            "/api/cps/write",
            Some(&format!(
                r#"{{"model_id":"{MODEL}","port":"{PORT}","codeplug_id":1,"user_id":1,"confirm":true}}"#
            )),
        ),
    )
    .await;
    let (status, _) = answered.expect("the request held the executor while the store was busy");
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(
        ticked.load(std::sync::atomic::Ordering::Relaxed),
        "the store was let go before the timer ran"
    );
    holder.join().expect("the holder thread");
}

#[tokio::test]
async fn writing_back_what_was_read_touches_nothing_on_the_radio() {
    let (app, radio) = radio_router();
    let (_, body) = request(
        app.clone(),
        "POST",
        "/api/cps/read",
        Some(&format!(r#"{{"model_id":"{MODEL}","port":"{PORT}"}}"#)),
    )
    .await;
    let job: CpsJob = serde_json::from_slice(&body).expect("json");
    let read = settle(&app, job.id).await;
    let codeplug_id = read.codeplug_id.expect("stored");
    assert_eq!(radio.writes(), 0);

    let (status, body) = request(
        app.clone(),
        "POST",
        "/api/cps/write",
        Some(&format!(
            r#"{{"model_id":"{MODEL}","port":"{PORT}","codeplug_id":{codeplug_id},"confirm":true}}"#
        )),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let job: CpsJob = serde_json::from_slice(&body).expect("json");
    let job = settle(&app, job.id).await;
    assert_eq!(job.state, CpsJobState::Done, "{:?}", job.error);
    assert_eq!(
        radio.writes(),
        0,
        "a codeplug written straight back must not change a byte"
    );
}

#[tokio::test]
async fn an_unconfirmed_write_is_refused_before_the_port_is_opened() {
    let (app, radio) = radio_router();
    let (_, body) = request(
        app.clone(),
        "POST",
        "/api/cps/read",
        Some(&format!(r#"{{"model_id":"{MODEL}","port":"{PORT}"}}"#)),
    )
    .await;
    let job: CpsJob = serde_json::from_slice(&body).expect("json");
    let codeplug_id = settle(&app, job.id).await.codeplug_id.expect("stored");

    let (status, body) = request(
        app,
        "POST",
        "/api/cps/write",
        Some(&format!(
            r#"{{"model_id":"{MODEL}","port":"{PORT}","codeplug_id":{codeplug_id},"confirm":false}}"#
        )),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let error: ApiError = serde_json::from_slice(&body).expect("json");
    assert!(error.error.contains("confirm"), "{}", error.error);
    assert_eq!(radio.writes(), 0);
}

#[tokio::test]
async fn editing_a_codeplug_writes_only_the_part_that_changed() {
    let (app, radio) = radio_router();
    let (_, body) = request(
        app.clone(),
        "POST",
        "/api/cps/read",
        Some(&format!(r#"{{"model_id":"{MODEL}","port":"{PORT}"}}"#)),
    )
    .await;
    let job: CpsJob = serde_json::from_slice(&body).expect("json");
    let codeplug_id = settle(&app, job.id).await.codeplug_id.expect("stored");

    let (_, body) = request(
        app.clone(),
        "GET",
        &format!("/api/cps/codeplugs/{codeplug_id}"),
        None,
    )
    .await;
    let mut detail: CpsCodeplugDetail = serde_json::from_slice(&body).expect("json");
    detail.codeplug.channels[0].name = "Renamed".to_owned();
    let zones = detail.codeplug.zones.iter_mut();
    let scan_lists = detail.codeplug.scan_lists.iter_mut();
    let links = zones
        .map(|zone| &mut zone.channels_a)
        .chain(scan_lists.map(|list| &mut list.channels));
    for name in links.flatten().filter(|name| *name == "PMR FM 1") {
        "Renamed".clone_into(name);
    }
    let update = serde_json::json!({
        "name": detail.info.name,
        "model_id": detail.info.model_id,
        "codeplug": detail.codeplug,
    });
    let (status, _) = request(
        app.clone(),
        "PATCH",
        &format!("/api/cps/codeplugs/{codeplug_id}"),
        Some(&update.to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (_, body) = request(
        app.clone(),
        "POST",
        "/api/cps/write",
        Some(&format!(
            r#"{{"model_id":"{MODEL}","port":"{PORT}","codeplug_id":{codeplug_id},"confirm":true}}"#
        )),
    )
    .await;
    let job: CpsJob = serde_json::from_slice(&body).expect("json");
    let job = settle(&app, job.id).await;
    assert_eq!(job.state, CpsJobState::Done, "{:?}", job.error);
    let writes = radio.writes();
    assert!(
        (1..=35 * 8).contains(&writes),
        "one renamed channel should send the channels again and nothing else, not {writes} blocks"
    );
}

#[tokio::test]
async fn a_codeplug_converted_for_another_radio_reports_what_would_not_fit() {
    let (app, _radio) = radio_router();
    let (_, body) = request(
        app.clone(),
        "POST",
        "/api/cps/read",
        Some(&format!(r#"{{"model_id":"{MODEL}","port":"{PORT}"}}"#)),
    )
    .await;
    let job: CpsJob = serde_json::from_slice(&body).expect("json");
    let codeplug_id = settle(&app, job.id).await.codeplug_id.expect("stored");

    let (status, body) = request(
        app.clone(),
        "POST",
        &format!("/api/cps/codeplugs/{codeplug_id}/convert"),
        Some(r#"{"target_model_id":"radtel-rt4d","name":"On the RT4D","store":true}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let converted: CpsConvertResponse = serde_json::from_slice(&body).expect("json");
    assert_eq!(converted.report.target_model, "radtel-rt4d");
    assert_eq!(converted.report.before.channels, 35);
    assert_eq!(converted.report.after.channels, 35);
    assert!(converted.codeplug.scan_lists.is_empty());
    assert!(
        converted
            .report
            .issues
            .iter()
            .any(|issue| issue.scope == IssueScope::ScanList),
        "the RT4D has no scan lists and the report must say so"
    );
    let stored = converted.stored_id.expect("stored under a new id");

    let (_, body) = request(app.clone(), "GET", "/api/cps/library", None).await;
    let library: CpsLibraryResponse = serde_json::from_slice(&body).expect("json");
    assert!(library.codeplugs.iter().any(|item| item.id == stored));
}

#[tokio::test]
async fn an_operator_is_stamped_onto_the_codeplug_that_gets_written() {
    let (app, _radio) = radio_router();
    let (status, body) = request(
        app.clone(),
        "POST",
        "/api/cps/users",
        Some(r#"{"name":"Julian","callsign":"OE1TEST","dmr_id":2328001}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let user: CreatedRowId = serde_json::from_slice(&body).expect("json");

    let (_, body) = request(
        app.clone(),
        "POST",
        "/api/cps/read",
        Some(&format!(r#"{{"model_id":"{MODEL}","port":"{PORT}"}}"#)),
    )
    .await;
    let job: CpsJob = serde_json::from_slice(&body).expect("json");
    let codeplug_id = settle(&app, job.id).await.codeplug_id.expect("stored");

    let (status, body) = request(
        app.clone(),
        "POST",
        &format!("/api/cps/codeplugs/{codeplug_id}/convert"),
        Some(&format!(
            r#"{{"target_model_id":"{MODEL}","user_id":{}}}"#,
            user.id
        )),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let converted: CpsConvertResponse = serde_json::from_slice(&body).expect("json");
    assert_eq!(converted.codeplug.radio_ids[0].number, 2_328_001);
    assert_eq!(converted.codeplug.radio_ids[0].name, "OE1TEST");
    assert_eq!(
        converted.codeplug.settings.default_radio_id.as_deref(),
        Some("OE1TEST")
    );
}

#[tokio::test]
async fn a_second_radio_and_its_owner_are_kept_side_by_side() {
    let app = test_router();
    let (status, body) = request(
        app.clone(),
        "POST",
        "/api/cps/users",
        Some(r#"{"name":"Club station","callsign":"OE1XYZ","dmr_id":2328002}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let owner: CreatedRowId = serde_json::from_slice(&body).expect("json");

    let (status, _) = request(
        app.clone(),
        "POST",
        "/api/cps/devices",
        Some(&format!(
            r#"{{"name":"Handheld","model_id":"{MODEL}","owner_id":{}}}"#,
            owner.id
        )),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = request(
        app.clone(),
        "POST",
        "/api/cps/devices",
        Some(r#"{"name":"Spare","model_id":"radtel-rt4d"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = request(app.clone(), "GET", "/api/cps/library", None).await;
    assert_eq!(status, StatusCode::OK);
    let library: CpsLibraryResponse = serde_json::from_slice(&body).expect("json");
    assert_eq!(library.users.len(), 1);
    assert_eq!(library.devices.len(), 2);
    assert_eq!(library.devices[0].owner_id, Some(owner.id));

    let (status, _) = request(
        app.clone(),
        "POST",
        "/api/cps/devices",
        Some(r#"{"name":"Spare","model_id":"radtel-rt4d"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    let (status, _) = request(
        app,
        "POST",
        "/api/cps/devices",
        Some(r#"{"name":"Mystery","model_id":"not-a-radio"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn merging_one_codeplug_into_another_keeps_both_sets_of_channels() {
    let (app, _radio) = radio_router();
    let (_, body) = request(
        app.clone(),
        "POST",
        "/api/cps/read",
        Some(&format!(r#"{{"model_id":"{MODEL}","port":"{PORT}"}}"#)),
    )
    .await;
    let job: CpsJob = serde_json::from_slice(&body).expect("json");
    let source = settle(&app, job.id).await.codeplug_id.expect("stored");

    let target = serde_json::json!({
        "name": "Empty plan",
        "model_id": MODEL,
        "codeplug": {
            "version": sdrmm_wire::cps::CODEPLUG_VERSION,
            "channels": [{
                "name": "Calling",
                "rx_hz": 145_500_000u64,
                "tx_hz": 145_500_000u64,
                "mode": "fm"
            }]
        }
    });
    let (status, body) = request(
        app.clone(),
        "POST",
        "/api/cps/codeplugs",
        Some(&target.to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let target: CreatedRowId = serde_json::from_slice(&body).expect("json");

    let (status, body) = request(
        app.clone(),
        "POST",
        &format!("/api/cps/codeplugs/{}/merge", target.id),
        Some(&format!(
            r#"{{"source_id":{source},"mode":"union","parts":["channels","contacts"]}}"#
        )),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let merged: CpsConvertResponse = serde_json::from_slice(&body).expect("json");
    assert_eq!(merged.codeplug.channels.len(), 36);
    assert_eq!(merged.codeplug.channels[0].name, "Calling");
    assert!(
        merged
            .codeplug
            .channels
            .iter()
            .any(|channel| channel.name == "PMR FM 1")
    );
    assert_eq!(merged.codeplug.contacts.len(), 1);
}

#[tokio::test]
async fn a_job_for_an_unknown_model_or_id_is_refused() {
    let (app, _radio) = radio_router();
    let (status, _) = request(
        app.clone(),
        "POST",
        "/api/cps/read",
        Some(&format!(r#"{{"model_id":"nothing","port":"{PORT}"}}"#)),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _) = request(app.clone(), "GET", "/api/cps/jobs/999", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _) = request(app, "GET", "/api/cps/codeplugs/999", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

async fn post(app: &Router, path: &str, body: serde_json::Value) -> (StatusCode, Vec<u8>) {
    let (status, answer) = request(app.clone(), "POST", path, Some(&body.to_string())).await;
    (status, answer.to_vec())
}

async fn created(app: &Router, path: &str, body: serde_json::Value) -> i64 {
    let (status, answer) = post(app, path, body).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&answer)
    );
    let row: CreatedRowId = serde_json::from_slice(&answer).expect("json");
    row.id
}

async fn read_off_the_radio(app: &Router) -> CpsCodeplugDetail {
    let (_, body) = post(
        app,
        "/api/cps/read",
        serde_json::json!({ "model_id": MODEL, "port": PORT }),
    )
    .await;
    let job: CpsJob = serde_json::from_slice(&body).expect("json");
    let job = settle(app, job.id).await;
    assert_eq!(job.state, CpsJobState::Done, "{:?}", job.error);
    let id = job.codeplug_id.expect("stored");
    let (_, body) = request(
        app.clone(),
        "GET",
        &format!("/api/cps/codeplugs/{id}"),
        None,
    )
    .await;
    serde_json::from_slice(&body).expect("json")
}

async fn only_group(app: &Router) -> CpsGroup {
    let (status, body) = request(app.clone(), "GET", "/api/cps/library", None).await;
    assert_eq!(status, StatusCode::OK);
    let library: CpsLibraryResponse = serde_json::from_slice(&body).expect("json");
    assert_eq!(library.groups.len(), 1);
    library.groups[0].clone()
}

fn state_of(group: &CpsGroup, device: i64) -> GroupRadioState {
    group
        .radios
        .iter()
        .find(|radio| radio.device_id == device)
        .expect("in the group")
        .state
}

async fn write_group_radio(app: &Router, group: i64, device: i64) -> CpsJob {
    let (status, body) = post(
        app,
        &format!("/api/cps/groups/{group}/write"),
        serde_json::json!({ "device_id": device, "port": PORT, "confirm": true }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let job: CpsJob = serde_json::from_slice(&body).expect("json");
    settle(app, job.id).await
}

#[tokio::test]
async fn a_group_gives_every_radio_the_same_codeplug_under_its_own_person() {
    let (app, radio) = radio_router();
    let mut shared = read_off_the_radio(&app).await;
    let group = created(
        &app,
        "/api/cps/groups",
        serde_json::json!({ "name": "Team", "codeplug_id": shared.info.id }),
    )
    .await;
    let radios = format!("/api/cps/groups/{group}/radios");
    let mut join = Vec::new();
    for (name, dmr_id, model) in [
        ("Ann", 1001, MODEL),
        ("Ben", 1002, "radtel-rt4d"),
        ("Cat", 1003, MODEL),
    ] {
        let body = serde_json::json!({ "name": name, "dmr_id": dmr_id, "model_id": model });
        join.push(created(&app, &radios, body).await);
    }
    let fresh = only_group(&app).await;
    assert!(
        fresh
            .radios
            .iter()
            .all(|radio| radio.state == GroupRadioState::New)
    );

    let job = write_group_radio(&app, group, join[0]).await;
    assert_eq!(job.state, CpsJobState::Done, "{:?}", job.error);
    let written = only_group(&app).await;
    assert_eq!(state_of(&written, join[0]), GroupRadioState::Current);
    assert_eq!(state_of(&written, join[1]), GroupRadioState::New);

    let ann = read_off_the_radio(&app).await.codeplug;
    assert_eq!(ann.radio_ids.len(), 1);
    assert_eq!(ann.radio_ids[0].number, 1001);
    assert_eq!(ann.keys, shared.codeplug.keys);
    assert_eq!(ann.zones, shared.codeplug.zones);
    let people: Vec<u32> = ann.contacts[shared.codeplug.contacts.len()..]
        .iter()
        .map(|contact| contact.number)
        .collect();
    assert_eq!(people, [1002, 1003]);

    let before = radio.writes();
    let again = write_group_radio(&app, group, join[0]).await;
    assert_eq!(again.state, CpsJobState::Done, "{:?}", again.error);
    assert_eq!(
        radio.writes(),
        before,
        "nothing changed, so nothing is sent"
    );

    shared.codeplug.contacts[0].number += 1;
    let (status, _) = request(
        app.clone(),
        "PATCH",
        &format!("/api/cps/codeplugs/{}", shared.info.id),
        Some(
            &serde_json::json!({
                "name": shared.info.name,
                "model_id": MODEL,
                "codeplug": shared.codeplug,
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let moved = only_group(&app).await;
    assert_eq!(state_of(&moved, join[0]), GroupRadioState::Behind);
}

#[tokio::test]
async fn a_group_radio_that_cannot_be_written_says_why() {
    let (app, radio) = radio_router();
    let group = created(
        &app,
        "/api/cps/groups",
        serde_json::json!({ "name": "Team" }),
    )
    .await;
    let radios = format!("/api/cps/groups/{group}/radios");
    let ann = serde_json::json!({ "name": "Ann", "dmr_id": 1001, "model_id": MODEL });
    let first = created(&app, &radios, ann.clone()).await;
    assert_eq!(
        state_of(&only_group(&app).await, first),
        GroupRadioState::NoCodeplug
    );

    let shared = read_off_the_radio(&app).await.info.id;
    let twin = serde_json::json!({ "name": "Ben", "dmr_id": 1001, "model_id": MODEL });
    let second = created(&app, &radios, twin).await;
    let (status, _) = request(
        app.clone(),
        "PATCH",
        &format!("/api/cps/groups/{group}"),
        Some(
            &serde_json::json!({
                "name": "Team",
                "codeplug_id": shared,
                "device_ids": [first, second],
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        state_of(&only_group(&app).await, second),
        GroupRadioState::SameDmrId
    );
    let (status, body) = post(
        &app,
        &format!("/api/cps/groups/{group}/write"),
        serde_json::json!({ "device_id": second, "port": PORT, "confirm": true }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let error: ApiError = serde_json::from_slice(&body).expect("json");
    assert!(error.error.contains("same DMR ID"), "{}", error.error);
    assert_eq!(radio.writes(), 0);

    let (status, _) = post(
        &app,
        &radios,
        serde_json::json!({ "name": "Cat", "dmr_id": 0, "model_id": MODEL }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_radio_that_left_a_group_comes_back_as_the_same_radio() {
    let app = test_router();
    let group = created(
        &app,
        "/api/cps/groups",
        serde_json::json!({ "name": "Team" }),
    )
    .await;
    let radios = format!("/api/cps/groups/{group}/radios");
    let ann = serde_json::json!({ "name": "Ann", "dmr_id": 1001, "model_id": MODEL });
    let first = created(&app, &radios, ann.clone()).await;
    let spare = created(&app, &radios, ann.clone()).await;
    assert_ne!(first, spare, "one person can carry two radios");

    let (status, _) = request(
        app.clone(),
        "PATCH",
        &format!("/api/cps/groups/{group}"),
        Some(&serde_json::json!({ "name": "Team", "device_ids": [spare] }).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(created(&app, &radios, ann).await, first);
}
