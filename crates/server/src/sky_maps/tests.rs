use sdrmm_wire::{
    DecoderEvent, EventOrigin, NO_CHANNEL, SkyPointing, SkyQuantity, SkyUnit, WorkspaceSnapshot,
};

use super::*;

fn reading(longitude_deg: f64, integral: f64) -> SkyReading {
    SkyReading {
        integration_s: 60.0,
        unit: SkyUnit::Kelvin,
        integral: Some(integral),
        pointing: Some(SkyPointing {
            azimuth_deg: 180.0,
            elevation_deg: 45.0,
            ra_deg: 10.0,
            dec_deg: 20.0,
            longitude_deg,
            latitude_deg: 0.0,
        }),
        ..SkyReading::default()
    }
}

fn record(reading: &SkyReading, sinks: &[&str]) -> DecodedRecord {
    DecodedRecord {
        origin: Some(EventOrigin {
            node: "spec".to_owned(),
            transmission: 0,
        }),
        device_set: 0,
        channel: NO_CHANNEL,
        at: "2026-12-14T03:00:00Z".to_owned(),
        freq_hz: 1.42e9,
        event: DecoderEvent::of(reading),
        sinks: sinks.iter().map(|&sink| sink.to_owned()).collect(),
        view: None,
        callsign: None,
    }
}

fn store() -> (Store, i64) {
    let store = Store::open(None).expect("a store");
    let workspace = store
        .create_workspace("sky", &WorkspaceSnapshot::empty())
        .expect("a workspace");
    (store, workspace)
}

fn stale(hub: &SkyMapHub) -> Vec<String> {
    let mut charts = locked(&hub.charts);
    let mut nodes: Vec<String> = charts
        .iter_mut()
        .filter_map(|(node, chart)| std::mem::take(&mut chart.stale).then(|| node.clone()))
        .collect();
    nodes.sort();
    nodes
}

#[test]
fn a_reading_lands_on_every_map_it_is_wired_into_and_is_saved() {
    let (store, workspace) = store();
    let hub = SkyMapHub::default();
    hub.open(&store, "map", SkyMapParams::default(), Some(workspace));
    hub.open(&store, "other", SkyMapParams::default(), Some(workspace));
    assert_eq!(stale(&hub), ["map", "other"]);
    hub.observe(&record(&reading(120.0, 5.0), &["map", "log"]));
    assert_eq!(stale(&hub), ["map"]);
    hub.save(&store);
    assert_eq!(
        store
            .sky_readings(workspace, "map", 10)
            .expect("read")
            .0
            .len(),
        1
    );
    assert!(
        store
            .sky_readings(workspace, "other", 10)
            .expect("read")
            .0
            .is_empty()
    );
    let status = locked(&hub.charts)["map"].status("map");
    assert_eq!((status.readings, status.cells.len()), (1, 1));
    assert_eq!(status.unit, "K km/s");
    assert_eq!(status.readouts.len(), 4);
}

#[test]
fn a_map_reads_back_what_the_store_kept() {
    let (store, workspace) = store();
    let first = SkyMapHub::default();
    first.open(&store, "map", SkyMapParams::default(), Some(workspace));
    first.observe(&record(&reading(120.0, 5.0), &["map"]));
    first.observe(&record(&reading(200.0, 7.0), &["map"]));
    first.save(&store);
    let again = SkyMapHub::default();
    again.open(&store, "map", SkyMapParams::default(), Some(workspace));
    assert_eq!(
        locked(&again.charts)["map"].readings,
        vec![reading(120.0, 5.0), reading(200.0, 7.0)]
    );
}

#[test]
fn other_events_and_unwired_maps_take_nothing() {
    let (store, workspace) = store();
    let hub = SkyMapHub::default();
    hub.open(&store, "map", SkyMapParams::default(), Some(workspace));
    stale(&hub);
    hub.observe(&record(&reading(120.0, 5.0), &["elsewhere"]));
    let mut other = record(&reading(120.0, 5.0), &["map"]);
    other.event = DecoderEvent::of(&sdrmm_wire::IdentReport::default());
    hub.observe(&other);
    assert!(stale(&hub).is_empty());
    assert!(locked(&hub.unsaved).is_empty());
}

#[test]
fn new_settings_redraw_the_map_and_keep_its_readings() {
    let (store, workspace) = store();
    let hub = SkyMapHub::default();
    hub.open(&store, "map", SkyMapParams::default(), Some(workspace));
    hub.observe(&record(&reading(120.0, 5.0), &["map"]));
    stale(&hub);
    hub.open(&store, "map", SkyMapParams::default(), Some(workspace));
    assert!(stale(&hub).is_empty());
    let coarse = SkyMapParams {
        cell_deg: 15.0,
        quantity: SkyQuantity::Power,
        ..SkyMapParams::default()
    };
    hub.open(&store, "map", coarse, Some(workspace));
    assert_eq!(stale(&hub), ["map"]);
    let status = locked(&hub.charts)["map"].status("map");
    assert_eq!((status.cell_deg, status.readings), (15.0, 1));
    assert_eq!(status.unit, "dBFS");
}

#[test]
fn maps_of_a_workspace_that_was_left_are_retired() {
    let (store, workspace) = store();
    let hub = SkyMapHub::default();
    hub.open(&store, "map", SkyMapParams::default(), Some(workspace));
    hub.open(&store, "gone", SkyMapParams::default(), Some(workspace));
    let wanted = HashMap::from([("map".to_owned(), SkyMapParams::default())]);
    hub.retire(&wanted, Some(workspace));
    assert_eq!(locked(&hub.charts).len(), 1);
    hub.retire(&wanted, Some(workspace + 1));
    assert!(locked(&hub.charts).is_empty());
}

#[test]
fn the_oldest_readings_make_room_and_the_store_follows() {
    let mut chart = Chart::default();
    for at in 0..MAX_SKY_MAP_READINGS + 3 {
        chart.take(reading(0.0, at as f64));
    }
    assert_eq!(chart.readings.len(), MAX_SKY_MAP_READINGS);
    assert_eq!(chart.dropped, 3);
    assert_eq!(chart.readings[0].integral, Some(3.0));
    assert_eq!(chart.status("map").dropped, 3);
}

#[test]
fn a_map_without_a_saved_workspace_lives_in_memory() {
    let (store, _) = store();
    let hub = SkyMapHub::default();
    hub.open(&store, "map", SkyMapParams::default(), None);
    hub.observe(&record(&reading(120.0, 5.0), &["map"]));
    assert!(locked(&hub.unsaved).is_empty());
    assert_eq!(locked(&hub.charts)["map"].readings.len(), 1);
    assert!(hub.fits("map").is_ok());
    assert!(matches!(hub.fits("nobody"), Err(SkyMapRefusal::Missing(_))));
}

#[test]
fn a_store_that_refuses_shows_on_the_map_and_keeps_the_readings_waiting() {
    let (store, workspace) = store();
    let hub = SkyMapHub::default();
    hub.open(&store, "map", SkyMapParams::default(), Some(workspace));
    hub.observe(&record(&reading(120.0, 5.0), &["map"]));
    stale(&hub);
    store
        .hold()
        .pragma_update(None, "query_only", true)
        .expect("a read-only store");
    hub.save(&store);
    assert!(locked(&hub.charts)["map"].error.is_some());
    assert_eq!(stale(&hub), ["map"]);
    assert_eq!(locked(&hub.unsaved).len(), 1);
}
