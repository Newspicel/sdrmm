use sdrmm_wire::{
    AtlasPhase, Change, IdentSignal, Modulation, ProtocolMatch, TransmissionState,
    WorkspaceSnapshot,
};

use super::{panorama::Panorama, *};

const LOW_HZ: f64 = 100_000_000.0;
const STEP_HZ: f64 = 1_000.0;
const CARRIER_HZ: f64 = 100_250_000.0;
const AT: &str = "2026-12-29T12:00:00Z";

fn stretch(round: u64, first_hz: f64, db: Vec<f32>) -> BandSweep {
    BandSweep {
        round,
        start_hz: LOW_HZ,
        stop_hz: LOW_HZ + 1_000_000.0,
        first_hz,
        step_hz: STEP_HZ,
        db,
        floor_db: -90.0,
        firmware: false,
        standing: false,
    }
}

/// The whole band of round `round` at the noise floor.
fn band(round: u64) -> BandSweep {
    stretch(round, LOW_HZ, vec![-90.0; 1_000])
}

fn heard(id: u64, hz: f64, state: TransmissionState) -> Transmission {
    Transmission {
        id,
        state,
        signal: IdentSignal {
            modulation: Modulation::Fm,
            frequency_hz: hz,
            bandwidth_hz: 12_500.0,
            snr_db: 20.0,
            ..IdentSignal::default()
        },
        start_sample: 0,
        end_sample: 0,
        sample_rate_hz: 48_000.0,
        duration_ms: 100,
        started_at: None,
        ended_at: None,
        decoder: None,
        decoder_confirmed: false,
        audio: None,
        error: None,
        transcript: None,
    }
}

fn burst(hz: f64) -> Transmission {
    heard(0, hz, TransmissionState::Completed)
}

/// Runs `rounds` rounds from `from`, each with what `sighted` gives for it, and tells what
/// the book told as they closed.
fn rounds(
    book: &mut Book,
    from: u64,
    rounds: u64,
    sighted: impl Fn(u64) -> Option<Transmission>,
) -> Vec<EmitterChange> {
    let mut told = Vec::new();
    for round in from..from + rounds {
        told.extend(book.sweep("monitor", &band(round)));
        if let Some(heard) = sighted(round) {
            book.sight(&heard, AT);
        }
    }
    told.extend(book.sweep("monitor", &band(from + rounds)));
    told
}

fn only(book: &Book) -> sdrmm_wire::Emitter {
    let emitters = book.emitters();
    assert_eq!(emitters.len(), 1, "{emitters:?}");
    emitters[0].clone()
}

fn kinds(told: &[EmitterChange]) -> Vec<Change> {
    told.iter().map(|change| change.change).collect()
}

#[test]
fn a_signal_seen_twice_becomes_known_while_learning_and_nothing_is_told() {
    let mut book = Book::new(AtlasMode::Learn);
    assert_eq!(book.phase(), AtlasPhase::Waiting);
    let told = rounds(&mut book, 1, 1, |_| Some(burst(CARRIER_HZ)));
    assert_eq!(only(&book).state, EmitterState::Seen);
    assert!(!only(&book).known);
    let told_later = rounds(&mut book, 2, 1, |_| Some(burst(CARRIER_HZ + 300.0)));
    let emitter = only(&book);
    assert_eq!(emitter.state, EmitterState::Known);
    assert!(emitter.known);
    assert_eq!((emitter.rounds_seen, emitter.rounds_looked), (2, 2));
    assert_eq!(emitter.first_seen, AT);
    assert!(told.is_empty() && told_later.is_empty());
    assert_eq!(book.phase(), AtlasPhase::Learning);
    assert_eq!(book.rounds(), 2);
}

#[test]
fn a_sighting_never_repeated_is_dropped_and_is_no_emitter_meanwhile() {
    let mut book = Book::new(AtlasMode::Watch);
    let told = rounds(&mut book, 1, 12, |round| {
        (round == 1).then(|| burst(CARRIER_HZ))
    });
    assert!(told.is_empty(), "{told:?}");
    assert!(book.emitters().is_empty());
}

#[test]
fn a_watch_tells_a_new_signal_once_and_knowing_it_ends_that() {
    let mut book = Book::new(AtlasMode::Watch);
    let told = rounds(&mut book, 1, 4, |_| Some(burst(CARRIER_HZ)));
    assert_eq!(kinds(&told), [Change::New]);
    assert_eq!(told[0].emitter.frequency_hz.round(), CARRIER_HZ);
    let emitter = only(&book);
    assert_eq!(emitter.state, EmitterState::New);
    assert_eq!(book.count(EmitterState::New), 1);
    assert!(book.know(emitter.id));
    assert!(!book.know(emitter.id + 1));
    assert_eq!(only(&book).state, EmitterState::Known);
    assert!(rounds(&mut book, 5, 3, |_| Some(burst(CARRIER_HZ))).is_empty());
}

#[test]
fn a_steady_signal_is_gone_after_three_missed_rounds_and_back_when_it_returns() {
    let mut book = Book::new(AtlasMode::Learn);
    rounds(&mut book, 1, 40, |_| Some(burst(CARRIER_HZ)));
    book.set_mode(AtlasMode::Watch);
    assert_eq!(only(&book).gone_after(), 3);
    let told = rounds(&mut book, 41, 2, |_| None);
    assert!(told.is_empty());
    assert_eq!(only(&book).state, EmitterState::Quiet);
    let told = rounds(&mut book, 43, 3, |_| None);
    assert_eq!(kinds(&told), [Change::Gone]);
    assert_eq!(only(&book).state, EmitterState::Gone);
    let told = rounds(&mut book, 46, 1, |_| Some(burst(CARRIER_HZ)));
    assert_eq!(kinds(&told), [Change::Back]);
    assert_eq!(only(&book).state, EmitterState::Known);
}

#[test]
fn a_signal_that_is_seldom_there_is_not_gone_for_being_quiet_a_while() {
    let mut book = Book::new(AtlasMode::Learn);
    rounds(&mut book, 1, 200, |round| {
        (round % 10 == 0).then(|| burst(CARRIER_HZ))
    });
    book.set_mode(AtlasMode::Watch);
    let emitter = only(&book);
    assert!(emitter.gone_after() > 30, "{}", emitter.gone_after());
    let told = rounds(&mut book, 201, 30, |_| None);
    assert!(told.is_empty(), "{told:?}");
    assert_eq!(only(&book).state, EmitterState::Quiet);
}

#[test]
fn a_round_that_did_not_sweep_past_a_signal_does_not_count_against_it() {
    let mut book = Book::new(AtlasMode::Learn);
    rounds(&mut book, 1, 3, |_| Some(burst(CARRIER_HZ)));
    let above = |round: u64| stretch(round, LOW_HZ + 500_000.0, vec![-90.0; 400]);
    book.sweep("monitor", &above(5));
    let before = only(&book);
    assert_eq!((before.rounds_looked, before.missed), (4, 1));
    for round in 6..40 {
        book.sweep("monitor", &above(round));
    }
    assert_eq!(only(&book), before);
}

#[test]
fn a_transmission_still_running_counts_in_every_round_until_it_ends() {
    let mut book = Book::new(AtlasMode::Learn);
    book.sweep("monitor", &band(1));
    book.sight(&heard(7, CARRIER_HZ, TransmissionState::Started), AT);
    rounds(&mut book, 2, 5, |_| None);
    assert_eq!(only(&book).rounds_seen, 6);
    book.sight(&heard(7, CARRIER_HZ, TransmissionState::Completed), AT);
    rounds(&mut book, 8, 2, |_| None);
    let emitter = only(&book);
    assert_eq!((emitter.rounds_seen, emitter.missed), (7, 2));
}

#[test]
fn lost_events_end_every_running_transmission() {
    let mut book = Book::new(AtlasMode::Learn);
    book.sweep("monitor", &band(1));
    book.sight(&heard(7, CARRIER_HZ, TransmissionState::Started), AT);
    rounds(&mut book, 2, 2, |_| None);
    book.lost();
    rounds(&mut book, 4, 2, |_| None);
    assert_eq!(only(&book).missed, 2);
}

#[test]
fn a_watch_tells_a_changed_protocol_width_and_level() {
    let mut book = Book::new(AtlasMode::Learn);
    let named = |name: &str, width_hz: f64, snr_db: f32| {
        let mut heard = burst(CARRIER_HZ);
        heard.decoder = Some(name.to_owned());
        heard.decoder_confirmed = true;
        heard.signal.bandwidth_hz = width_hz;
        heard.signal.snr_db = snr_db;
        heard
    };
    rounds(&mut book, 1, 20, |_| Some(named("pocsag", 12_500.0, 20.0)));
    assert_eq!(only(&book).protocol.as_deref(), Some("POCSAG"));
    assert_eq!(only(&book).label, "POCSAG");
    book.set_mode(AtlasMode::Watch);
    assert!(rounds(&mut book, 21, 5, |_| Some(named("pocsag", 14_000.0, 24.0))).is_empty());

    let told = rounds(&mut book, 26, 1, |_| Some(named("flex", 14_000.0, 24.0)));
    assert_eq!(kinds(&told), [Change::Changed]);
    assert_eq!(told[0].detail.as_deref(), Some("POCSAG to FLEX"));

    let told = rounds(&mut book, 27, 20, |_| Some(named("flex", 50_000.0, 24.0)));
    assert_eq!(kinds(&told), [Change::Changed], "{told:?}");
    assert!(
        told[0]
            .detail
            .as_deref()
            .is_some_and(|detail| detail.ends_with("kHz"))
    );

    let told = rounds(&mut book, 47, 20, |_| Some(named("flex", 50_000.0, 45.0)));
    assert_eq!(kinds(&told), [Change::Changed], "{told:?}");
    assert!(
        told[0]
            .detail
            .as_deref()
            .is_some_and(|detail| detail.ends_with("dB"))
    );
}

#[test]
fn an_unconfirmed_guess_never_replaces_a_confirmed_protocol() {
    let mut book = Book::new(AtlasMode::Learn);
    let mut decoded = burst(CARRIER_HZ);
    decoded.decoder = Some("pocsag".to_owned());
    decoded.decoder_confirmed = true;
    let mut guessed = burst(CARRIER_HZ);
    guessed.signal.candidates = vec![ProtocolMatch {
        name: "FLEX".to_owned(),
        type_id: None,
        score: 0.4,
        confirmed: false,
        why: String::new(),
    }];
    book.sweep("monitor", &band(1));
    book.sight(&guessed, AT);
    assert_eq!(only(&book).protocol.as_deref(), Some("FLEX"));
    book.sight(&decoded, AT);
    book.sight(&guessed, AT);
    let emitter = only(&book);
    assert_eq!(emitter.protocol.as_deref(), Some("POCSAG"));
    assert!(emitter.confirmed);
}

#[test]
fn neighbours_stay_apart_and_a_sighting_joins_the_nearest() {
    let mut book = Book::new(AtlasMode::Learn);
    book.sweep("monitor", &band(1));
    book.sight(&burst(CARRIER_HZ), AT);
    book.sight(&burst(CARRIER_HZ + 25_000.0), AT);
    book.sight(&burst(CARRIER_HZ + 24_000.0), AT);
    book.sight(&burst(CARRIER_HZ - 1_000.0), AT);
    let emitters = book.emitters();
    assert_eq!(emitters.len(), 2);
    assert!(emitters[0].frequency_hz < CARRIER_HZ);
    assert!(emitters[1].frequency_hz < CARRIER_HZ + 25_000.0);
}

#[test]
fn noise_and_a_problem_are_no_sighting() {
    let mut book = Book::new(AtlasMode::Learn);
    book.sweep("monitor", &band(1));
    let mut nothing = burst(CARRIER_HZ);
    nothing.signal.modulation = Modulation::None;
    book.sight(&nothing, AT);
    book.sight(&heard(1, CARRIER_HZ, TransmissionState::Problem), AT);
    assert!(book.emitters().is_empty());
}

#[test]
fn once_takes_the_first_whole_round_and_then_holds() {
    let mut book = Book::new(AtlasMode::Once);
    book.sweep("monitor", &stretch(1, LOW_HZ + 900_000.0, vec![-90.0; 100]));
    book.sight(&burst(CARRIER_HZ), AT);
    assert!(
        book.emitters().is_empty(),
        "a round joined halfway is not taken"
    );
    assert_eq!(book.panorama().extent(), None);

    book.sweep("monitor", &band(2));
    assert_eq!(book.phase(), AtlasPhase::Sweeping);
    book.sight(&burst(CARRIER_HZ), AT);
    book.sweep("monitor", &band(3));
    assert_eq!(book.phase(), AtlasPhase::Held);
    assert_eq!(book.rounds(), 1);
    let held = (book.revision(), book.sweeps());

    book.sight(&burst(CARRIER_HZ + 100_000.0), AT);
    rounds(&mut book, 4, 3, |_| Some(burst(CARRIER_HZ + 200_000.0)));
    assert_eq!((book.revision(), book.sweeps()), held);
    assert_eq!(book.emitters().len(), 1);

    book.set_mode(AtlasMode::Learn);
    assert_eq!(book.phase(), AtlasPhase::Learning);
}

#[test]
fn two_monitors_keep_their_own_rounds() {
    let mut book = Book::new(AtlasMode::Learn);
    let high = |round: u64| BandSweep {
        start_hz: 400e6,
        stop_hz: 401e6,
        ..stretch(round, 400e6, vec![-90.0; 1_000])
    };
    for round in 1..=4 {
        book.sweep("low", &band(round));
        book.sight(&burst(CARRIER_HZ), AT);
        book.sweep("high", &high(100 + round));
    }
    let emitter = only(&book);
    assert_eq!(
        (emitter.rounds_seen, emitter.rounds_looked, emitter.missed),
        (3, 3, 0)
    );
    assert_eq!(book.band(), Some((LOW_HZ, 401e6)));
}

#[test]
fn forgetting_and_clearing_start_over() {
    let mut book = Book::new(AtlasMode::Watch);
    rounds(&mut book, 1, 3, |_| Some(burst(CARRIER_HZ)));
    let id = only(&book).id;
    assert!(book.forget(id));
    assert!(!book.forget(id));
    assert!(book.emitters().is_empty());
    let told = rounds(&mut book, 4, 3, |_| Some(burst(CARRIER_HZ)));
    assert_eq!(kinds(&told), [Change::New]);
    assert_ne!(only(&book).id, id);

    let revision = book.revision();
    book.clear();
    assert!(book.emitters().is_empty());
    assert_eq!(book.panorama().extent(), None);
    assert_eq!((book.rounds(), book.mode()), (0, AtlasMode::Watch));
    assert!(book.revision() > revision);
}

#[test]
fn a_restored_book_knows_what_it_knew() {
    let mut book = Book::new(AtlasMode::Learn);
    rounds(&mut book, 1, 5, |_| Some(burst(CARRIER_HZ)));
    let json = serde_json::to_string(&book.saved()).expect("json");
    let mut restored = Book::restored(AtlasMode::Watch, serde_json::from_str(&json).expect("read"));
    assert_eq!(restored.emitters(), book.emitters());
    assert_eq!(restored.rounds(), 5);
    let told = rounds(&mut restored, 50, 3, |_| {
        Some(burst(CARRIER_HZ + 400_000.0))
    });
    assert_eq!(kinds(&told), [Change::New]);
    assert_ne!(told[0].emitter.id, book.emitters()[0].id);
}

fn view(panorama: &Panorama, points: u32) -> AtlasPanorama {
    panorama.view(PanoramaQuery {
        points: Some(points),
        ..PanoramaQuery::default()
    })
}

#[test]
fn the_panorama_keeps_the_newest_round_the_peak_and_how_often_a_bin_is_busy() {
    let mut panorama = Panorama::default();
    let with = |db: f32| {
        let mut bins = vec![-90.0f32; 1_000];
        bins[250] = db;
        bins[400] = -72.0;
        bins
    };
    panorama.fold(&stretch(1, LOW_HZ, with(-40.0)), 1);
    panorama.fold(&stretch(2, LOW_HZ, with(-90.0)), 2);
    panorama.fold(&stretch(3, LOW_HZ, with(-60.0)), 3);
    panorama.fold(&stretch(3, LOW_HZ, with(-55.0)), 3);
    assert_eq!(panorama.extent(), Some((LOW_HZ, LOW_HZ + 1_000_000.0)));
    let whole = view(&panorama, 2_048);
    assert_eq!(
        (whole.first_hz, whole.step_hz, whole.latest.len()),
        (LOW_HZ, STEP_HZ, 1_000)
    );
    assert_eq!(
        whole.latest[250],
        Some(-55.0),
        "the peak within the newest round"
    );
    assert_eq!(whole.hold[250], Some(-40.0));
    assert_eq!(whole.occupancy[250], Some(2.0 / 3.0));
    assert_eq!(whole.occupancy[251], Some(0.0));
    assert_eq!(whole.hold[251], Some(-90.0));
    assert_eq!(
        whole.occupancy[400],
        Some(0.0),
        "a noise peak is not a signal"
    );
}

#[test]
fn a_reduced_panorama_keeps_the_peak_of_the_bins_it_joins_and_leaves_gaps_empty() {
    let mut panorama = Panorama::default();
    let mut bins = vec![-90.0f32; 400];
    bins[10] = -30.0;
    panorama.fold(&stretch(1, LOW_HZ, bins), 1);
    panorama.fold(&stretch(1, LOW_HZ + 800_000.0, vec![-80.0; 200]), 1);
    let reduced = view(&panorama, 10);
    assert_eq!(reduced.latest.len(), 10);
    assert_eq!(reduced.step_hz, 100_000.0);
    assert_eq!(reduced.latest[0], Some(-30.0));
    assert_eq!(reduced.latest[5], None, "never swept");
    assert_eq!(reduced.occupancy[5], None);
    assert_eq!(reduced.latest[9], Some(-80.0));

    let part = panorama.view(PanoramaQuery {
        start_hz: Some(LOW_HZ + 800_000.0),
        stop_hz: Some(LOW_HZ + 2_000_000.0),
        points: Some(2_048),
    });
    assert_eq!(
        (part.first_hz, part.latest.len()),
        (LOW_HZ + 800_000.0, 200)
    );
}

#[test]
fn a_sweep_on_another_grid_starts_the_panorama_again_and_one_too_far_is_left_out() {
    let mut panorama = Panorama::default();
    panorama.fold(&stretch(1, LOW_HZ, vec![-90.0; 100]), 1);
    panorama.fold(
        &BandSweep {
            step_hz: 5_000.0,
            ..stretch(2, LOW_HZ, vec![-80.0; 10])
        },
        2,
    );
    assert_eq!(panorama.extent(), Some((LOW_HZ, LOW_HZ + 50_000.0)));
    assert!(!panorama.over());
    panorama.fold(
        &BandSweep {
            step_hz: 5_000.0,
            ..stretch(2, 5.9e9, vec![-80.0; 10])
        },
        2,
    );
    assert!(panorama.over());
    assert_eq!(panorama.extent(), Some((LOW_HZ, LOW_HZ + 50_000.0)));
}

fn record(event: DecoderEvent, sinks: &[&str]) -> DecodedRecord {
    DecodedRecord {
        origin: Some(EventOrigin {
            node: "monitor".to_owned(),
            transmission: 0,
        }),
        device_set: 3,
        channel: NO_CHANNEL,
        at: AT.to_owned(),
        freq_hz: CARRIER_HZ,
        event,
        sinks: sinks.iter().map(|&sink| sink.to_owned()).collect(),
        view: None,
        callsign: None,
    }
}

fn store() -> (Store, i64) {
    let store = Store::open(None).expect("a store");
    let workspace = store
        .create_workspace("atlas", &WorkspaceSnapshot::empty())
        .expect("a workspace");
    (store, workspace)
}

/// Feeds `rounds` rounds with the carrier in each, the way the decoded feed would.
fn feed(hub: &AtlasHub, from: u64, rounds: u64, sinks: &[&str]) -> Vec<DecodedRecord> {
    let mut told = Vec::new();
    for round in from..=from + rounds {
        told.extend(hub.observe(&record(DecoderEvent::of(&band(round)), sinks)));
        told.extend(hub.observe(&record(DecoderEvent::of(&burst(CARRIER_HZ)), sinks)));
    }
    told
}

#[test]
fn a_watching_atlas_tells_a_new_signal_as_its_own_event() {
    let (store, workspace) = store();
    let hub = AtlasHub::default();
    hub.open(&store, "atlas", AtlasMode::Watch, Some(workspace));
    hub.open(&store, "other", AtlasMode::Learn, Some(workspace));
    let told = feed(&hub, 1, 3, &["atlas", "log"]);
    assert_eq!(told.len(), 1);
    let change = told[0]
        .event
        .read::<EmitterChange>()
        .expect("an emitter change");
    assert_eq!(change.change, Change::New);
    assert_eq!(
        told[0].origin.as_ref().map(|origin| origin.node.as_str()),
        Some("atlas")
    );
    assert_eq!((told[0].device_set, told[0].at.as_str()), (3, AT));
    assert_eq!(told[0].freq_hz, change.emitter.frequency_hz);

    let status = locked(&hub.leaves)["atlas"].status("atlas");
    assert_eq!((status.emitters, status.fresh, status.gone), (1, 1, 0));
    assert_eq!((status.phase, status.round), (AtlasPhase::Watching, 3));
    assert_eq!(
        (status.start_hz, status.stop_hz),
        (Some(LOW_HZ), Some(LOW_HZ + 1e6))
    );
    assert_eq!(status.readouts.len(), 5);
    assert_eq!(hub.emitters("other").expect("the other atlas").emitters, []);
    assert_eq!(
        hub.emitters("none"),
        Err(AtlasRefusal::Missing("none".to_owned()))
    );
}

#[test]
fn an_atlas_is_saved_and_read_back_and_clearing_empties_the_store_too() {
    let (store, workspace) = store();
    let hub = AtlasHub::default();
    hub.open(&store, "atlas", AtlasMode::Learn, Some(workspace));
    feed(&hub, 1, 3, &["atlas"]);
    hub.save(&store, SAVE_EVERY);
    hub.flush(&store);
    let kept = hub.emitters("atlas").expect("emitters");
    assert_eq!(kept.emitters.len(), 1);

    let reopened = AtlasHub::default();
    reopened.open(&store, "atlas", AtlasMode::Watch, Some(workspace));
    assert_eq!(
        reopened.emitters("atlas").expect("emitters").emitters,
        kept.emitters
    );
    let status = locked(&reopened.leaves)["atlas"].status("atlas");
    assert_eq!((status.round, status.error), (3, None));

    let id = kept.emitters[0].id;
    assert_eq!(
        reopened.apply(&store, "atlas", AtlasAction::Forget { id: id + 1 }),
        Err(AtlasRefusal::NoEmitter(id + 1))
    );
    let cleared = reopened
        .apply(&store, "atlas", AtlasAction::Clear)
        .expect("cleared");
    assert_eq!((cleared.emitters, cleared.round), (0, 0));
    assert_eq!(store.atlas_book(workspace, "atlas").expect("read"), None);
}

#[test]
fn an_unreadable_stored_atlas_starts_empty_and_says_so() {
    let (store, workspace) = store();
    store.save_atlas(workspace, "atlas", "{").expect("save");
    let hub = AtlasHub::default();
    hub.open(&store, "atlas", AtlasMode::Learn, Some(workspace));
    let status = locked(&hub.leaves)["atlas"].status("atlas");
    assert!(status.error.is_some());
    assert_eq!(status.emitters, 0);
}

#[test]
fn lost_events_show_on_every_atlas_and_a_status_is_told_only_when_it_moved() {
    let (store, workspace) = store();
    let hub = AtlasHub::default();
    hub.open(&store, "atlas", AtlasMode::Learn, Some(workspace));
    let news = |hub: &AtlasHub| {
        locked(&hub.leaves)
            .get_mut("atlas")
            .and_then(|leaf| leaf.news("atlas"))
    };
    assert!(news(&hub).is_some(), "a new atlas is told");
    assert!(news(&hub).is_none());
    hub.lost(7);
    assert_eq!(news(&hub).map(|status| status.dropped), Some(7));
    feed(&hub, 1, 1, &["atlas"]);
    assert!(news(&hub).is_some());
    assert!(news(&hub).is_none());
}

#[test]
fn an_atlas_of_another_workspace_is_saved_before_it_is_let_go() {
    let (store, workspace) = store();
    let hub = AtlasHub::default();
    hub.open(&store, "atlas", AtlasMode::Learn, Some(workspace));
    feed(&hub, 1, 3, &["atlas"]);
    let wanted = HashMap::from([("atlas".to_owned(), AtlasMode::Learn)]);
    hub.retire(&store, &wanted, Some(workspace));
    assert!(
        store
            .atlas_book(workspace, "atlas")
            .expect("read")
            .is_none()
    );
    hub.retire(&store, &wanted, Some(workspace + 1));
    assert!(locked(&hub.leaves).is_empty());
    assert!(
        store
            .atlas_book(workspace, "atlas")
            .expect("read")
            .is_some()
    );
}
