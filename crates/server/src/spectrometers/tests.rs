use std::sync::Arc;

use sdrmm_orbit::Observer;
use sdrmm_wire::{HYDROGEN_LINE_HZ, SkyPointing};

use super::*;

const BINS: usize = 4_096;
const SPAN_HZ: f32 = 2_400_000.0;

fn wiring() -> Wiring {
    Wiring {
        settings: SpectrometerParams::default(),
        wanted: true,
        radio: Some(Radio {
            device_set: 0,
            stream: 0,
        }),
        position: Some("gps".to_owned()),
        mount: None,
    }
}

fn mount() -> Mount {
    Mount {
        node: "rot".to_owned(),
        tolerance_deg: 2.0,
    }
}

fn frame(center_hz: f64, level_db: f32) -> SpectrumSnapshot {
    SpectrumSnapshot {
        seq: 0,
        timestamp: 0,
        center_hz,
        span_hz: SPAN_HZ,
        db: Arc::from(vec![level_db; BINS]),
    }
}

fn capture(seconds: f64) -> Capture {
    let settings = SpectrometerParams::default();
    let band = Band::of(HYDROGEN_LINE_HZ, f64::from(SPAN_HZ), BINS, &settings).expect("a band");
    Capture {
        band,
        mean: Arc::from(vec![1e-6; BINS]),
        seconds,
        started: jiff::Timestamp::UNIX_EPOCH,
        look: None,
    }
}

fn looking(azimuth_deg: f64, ra_deg: f64) -> Look {
    Look {
        pointing: SkyPointing {
            azimuth_deg,
            elevation_deg: 30.0,
            ra_deg,
            dec_deg: 20.0,
            longitude_deg: 0.0,
            latitude_deg: 0.0,
        },
        lsr_km_s: 0.0,
        site: Observer {
            latitude_deg: 52.0,
            longitude_deg: 13.0,
            altitude_m: 0.0,
        },
    }
}

fn hub_with(node: &str, wiring: Wiring) -> (SpectrometerHub, u64) {
    let hub = SpectrometerHub::default();
    hub.apply(HashMap::from([(node.to_owned(), wiring)]));
    let generation = hub.lock().get(node).expect("session").generation;
    (hub, generation)
}

#[test]
fn it_runs_only_switched_on_with_a_lane_and_valid_settings() {
    assert!(wiring().runs());
    assert!(
        !Wiring {
            wanted: false,
            ..wiring()
        }
        .runs()
    );
    assert!(
        !Wiring {
            radio: None,
            ..wiring()
        }
        .runs()
    );
    let mut invalid = wiring();
    invalid.settings.integration_s = 0;
    assert!(!invalid.runs());
}

#[test]
fn only_a_new_lane_a_new_band_or_the_switch_starts_it_over() {
    let base = wiring();
    let mut gentler = wiring();
    gentler.settings.baseline_order = 3;
    gentler.settings.integration_s = 600;
    gentler.mount = Some(mount());
    assert!(!base.restarts(&gentler));
    let mut moved = wiring();
    moved.settings.offset_hz = 100_000;
    assert!(base.restarts(&moved));
    let other_lane = Wiring {
        radio: Some(Radio {
            device_set: 1,
            stream: 0,
        }),
        ..wiring()
    };
    assert!(base.restarts(&other_lane));
    let off = Wiring {
        wanted: false,
        ..wiring()
    };
    assert!(base.restarts(&off));
}

#[test]
fn a_new_session_starts_and_an_unchanged_patch_changes_nothing() {
    let hub = SpectrometerHub::default();
    let wanted = || HashMap::from([("spec".to_owned(), wiring())]);
    assert_eq!(hub.apply(wanted()), [("spec".to_owned(), true)]);
    assert!(hub.apply(wanted()).is_empty());
    assert!(hub.apply(HashMap::new()).is_empty());
    assert!(hub.status("spec").is_none());
}

#[test]
fn a_gentle_change_keeps_the_integration_and_a_new_band_drops_it() {
    let (hub, generation) = hub_with("spec", wiring());
    assert!(
        hub.progress("spec", generation, Some(capture(10.0)))
            .is_some()
    );
    let mut gentler = wiring();
    gentler.settings.baseline_order = 3;
    let changed = hub.apply(HashMap::from([("spec".to_owned(), gentler.clone())]));
    assert_eq!(changed, [("spec".to_owned(), false)]);
    assert!(hub.status("spec").expect("status").spectrum.is_some());
    let mut moved = gentler;
    moved.settings.bandwidth_hz = Some(500_000);
    let changed = hub.apply(HashMap::from([("spec".to_owned(), moved)]));
    assert_eq!(changed, [("spec".to_owned(), true)]);
    assert!(hub.status("spec").expect("status").spectrum.is_none());
}

#[test]
fn a_finished_integration_counts_and_stays_shown_until_the_next_grows() {
    let (hub, generation) = hub_with("spec", wiring());
    let status = hub
        .progress("spec", generation, Some(capture(10.0)))
        .expect("status");
    assert_eq!(status.readings, 0);
    assert_eq!(status.reading.expect("a reading").integration_s, 10.0);
    let (status, reading) = hub
        .finish("spec", generation, capture(60.0))
        .expect("status");
    assert_eq!((status.readings, reading.integration_s), (1, 60.0));
    assert_eq!(status.reading.expect("shown").integration_s, 60.0);
    let status = hub
        .progress("spec", generation, Some(capture(1.0)))
        .expect("status");
    assert_eq!(status.reading.expect("shown").integration_s, 1.0);
    assert_eq!(status.readouts.len(), 11);
}

#[test]
fn silence_waits_in_words_and_lost_frames_are_counted() {
    let (hub, generation) = hub_with("spec", wiring());
    let status = hub.progress("spec", generation, None).expect("status");
    assert_eq!(status.waiting.as_deref(), Some(NOT_HEARD));
    assert_eq!(status.error, None);
    hub.lost("spec", generation, 3);
    hub.lost("spec", generation, 4);
    let status = hub
        .progress("spec", generation, Some(capture(1.0)))
        .expect("status");
    assert_eq!((status.lost_frames, status.waiting), (7, None));
}

#[test]
fn a_session_that_moved_on_ignores_its_old_run() {
    let (hub, generation) = hub_with("spec", wiring());
    hub.lock().get_mut("spec").expect("session").halt();
    assert!(
        hub.progress("spec", generation, Some(capture(1.0)))
            .is_none()
    );
    assert!(hub.finish("spec", generation, capture(60.0)).is_none());
    assert!(hub.ended("spec", generation, None).is_none());
    assert!(hub.wiring("spec", generation).is_none());
}

#[test]
fn a_run_that_ends_in_a_fault_says_so() {
    let (hub, generation) = hub_with("spec", wiring());
    let status = hub
        .ended("spec", generation, Some(RADIO_GONE.to_owned()))
        .expect("status");
    assert!(!status.running);
    assert_eq!(status.error.as_deref(), Some(RADIO_GONE));
}

#[test]
fn a_load_is_kept_from_the_integration_under_way_and_fits_only_its_band() {
    let (hub, generation) = hub_with("spec", wiring());
    {
        let sessions = hub.lock();
        let session = sessions.get("spec").expect("session");
        assert!(matches!(session.load(), Err(SpectrometerRefusal::Empty)));
    }
    hub.progress("spec", generation, Some(capture(10.0)));
    {
        let mut sessions = hub.lock();
        let session = sessions.get_mut("spec").expect("session");
        session.reference = Some(session.load().ok().expect("a load"));
        assert!(session.view().reference && !session.view().hot);
        let elsewhere = session.reference.as_mut().expect("held");
        elsewhere.band.first_hz += 5_000.0;
        assert!(!session.view().reference);
    }
    assert!(matches!(
        hub.fits("nobody", SpectrumTake::Shown),
        Err(SpectrometerRefusal::Missing(_))
    ));
    assert!(matches!(
        hub.fits("spec", SpectrumTake::Finished),
        Err(SpectrometerRefusal::Empty)
    ));
    let file = hub.fits("spec", SpectrumTake::Shown).ok().expect("a file");
    assert_eq!(file.len() % 2_880, 0);
    assert!(file.starts_with(b"SIMPLE  ="));
}

#[test]
fn frames_add_up_and_a_retune_starts_over() {
    let settings = SpectrometerParams::default();
    let mut chunk = None;
    add(&mut chunk, &frame(HYDROGEN_LINE_HZ, -60.0), &settings);
    add(&mut chunk, &frame(HYDROGEN_LINE_HZ, -60.0), &settings);
    assert_eq!(chunk.as_ref().map(|chunk| chunk.power.frames()), Some(2));
    let mean = chunk.as_ref().expect("a chunk").capture(None).mean;
    assert!((mean[100] - 1e-6).abs() < 1e-12, "{}", mean[100]);
    add(&mut chunk, &frame(HYDROGEN_LINE_HZ + 1e6, -60.0), &settings);
    assert_eq!(chunk.as_ref().map(|chunk| chunk.power.frames()), Some(1));
    let beyond = SpectrometerParams {
        offset_hz: 50_000_000,
        bandwidth_hz: Some(10_000),
        ..settings
    };
    add(&mut chunk, &frame(HYDROGEN_LINE_HZ, -60.0), &beyond);
    assert!(chunk.is_none());
}

#[test]
fn only_leaving_both_the_horizon_spot_and_the_sky_spot_is_a_slew() {
    let settings = SpectrometerParams::default();
    let band = Band::of(HYDROGEN_LINE_HZ, f64::from(SPAN_HZ), BINS, &settings).expect("a band");
    let mut chunk = Chunk::new(band);
    chunk.note(Some(looking(100.0, 50.0)), 60.0);
    let mount = mount();
    let tracking = looking(130.0, 50.5);
    let drifting = looking(100.0, 80.0);
    let slewed = looking(130.0, 80.0);
    assert!(!chunk.slewed(Some(&mount), Some(&tracking)));
    assert!(!chunk.slewed(Some(&mount), Some(&drifting)));
    assert!(chunk.slewed(Some(&mount), Some(&slewed)));
    assert!(!chunk.slewed(None, Some(&slewed)));
    assert!(!chunk.slewed(Some(&mount), None));
}

#[test]
fn a_reading_belongs_where_the_antenna_looked_at_its_middle() {
    let settings = SpectrometerParams::default();
    let band = Band::of(HYDROGEN_LINE_HZ, f64::from(SPAN_HZ), BINS, &settings).expect("a band");
    let mut chunk = Chunk::new(band);
    chunk.note(Some(looking(100.0, 50.0)), 3_600.0);
    assert_eq!(chunk.middle, None);
    assert_eq!(
        chunk.capture(Some(looking(101.0, 50.0))).look,
        Some(looking(101.0, 50.0))
    );
    chunk.note(Some(looking(102.0, 50.0)), 0.0);
    assert_eq!(
        chunk.capture(Some(looking(103.0, 50.0))).look,
        Some(looking(102.0, 50.0))
    );
    assert_eq!(chunk.origin, Some(looking(100.0, 50.0)));
}

#[test]
fn a_reading_goes_out_under_its_node_at_its_frequency() {
    let reading = capture(60.0)
        .measure(&SpectrometerParams::default(), Loads::default())
        .reading;
    let sent = record("spec", &reading);
    assert_eq!(
        sent.origin.map(|origin| origin.node).as_deref(),
        Some("spec")
    );
    assert_eq!(sent.freq_hz, reading.frequency_hz);
    assert_eq!(sent.event.read::<SkyReading>(), Some(reading));
}
