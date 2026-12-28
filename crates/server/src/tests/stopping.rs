use super::*;
use crate::{decoded::Decoded, events::Routed};

#[tokio::test]
async fn a_stop_right_after_a_change_keeps_it() {
    let file = tempfile::NamedTempFile::new().expect("temp db");
    let store = Arc::new(Store::open(Some(file.path())).expect("open"));
    let state = state_over(store);
    let (app, background) = router_with_state(state.clone(), &ServerOptions::default());
    let set = open_virtual_radio(&app).await;
    let node = radio_at(&app, set).await;
    let (status, _) = patch_node_device(&app, &node, r#"{"center_hz":145500000.0}"#).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let record = adsb_record(&recent(0), set, "3C6444", "DLH1");
    let routed = Routed::unattributed(record);
    state
        .decoded
        .send(Decoded::Record(std::sync::Arc::new(routed)))
        .expect("the log listens");

    Stopper::new(&state).stop().await;
    drop(background);

    let store = Store::open(Some(file.path())).expect("reopen");
    let active = store.active_workspace().expect("read").expect("active");
    let saved = store.workspace_state(active.info.id).expect("settings");
    assert_eq!(
        saved
            .device(&node)
            .and_then(|device| device.settings.center_hz),
        Some(145_500_000.0)
    );
    let (_, rows) = store
        .query_decoder_log(&sdrmm_wire::DecoderLogQuery::default())
        .expect("log");
    assert_eq!(rows, 1);
}

#[tokio::test]
async fn a_stop_that_waits_still_takes_the_transmitter_off_the_air() {
    let (app, state) = test_router_with_state();
    transmit::on_the_bench(&app, &transmit::station("nfm")).await;
    transmit::acted(&app, "tx", transmit::arm()).await;
    assert_eq!(state.engine.transmitters().len(), 1);

    let (release, held) = std::sync::mpsc::channel::<()>();
    let (locked, taken) = tokio::sync::oneshot::channel();
    let gate = state.apply_gate.clone();
    let holding = std::thread::spawn(move || {
        let _applying = crate::rest::lock_gate(&gate);
        let _ = locked.send(());
        let _ = held.recv();
    });
    taken.await.expect("the gate is held");
    let stopper = Stopper::new(&state);
    let stopping = tokio::spawn(async move { stopper.stop().await });
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while !state.engine.transmitters().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("off the air while saving waits");
    release.send(()).expect("still held");
    holding.join().expect("let go");
    stopping.await.expect("stopped");
}
