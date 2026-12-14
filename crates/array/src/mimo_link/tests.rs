use sdrmm_modem::mimo::link::{Mode, Modulator};

use super::*;
use crate::bench::{Bench, Sink, block, noise};

const RATE: f64 = 1_000_000.0;
const OFFSET_HZ: f64 = 150_000.0;
const BLOCK: usize = 20_000;

/// A burst as two lanes of a radio at `RATE` hear it, `OFFSET_HZ` off centre, each lane a
/// mix of both streams of its own.
fn heard(text: &[u8]) -> [Vec<Complex<f32>>; 2] {
    let mut streams = [Vec::new(), Vec::new()];
    Modulator::new()
        .burst(text, Mode::default(), &mut streams)
        .expect("a burst");
    let up = (RATE / RATE_HZ) as usize;
    let len = (streams[0].len() + 2_000) * up;
    let len = len.div_ceil(BLOCK) * BLOCK + 4 * BLOCK;
    let paths = [
        [Complex::new(0.9, 0.1), Complex::new(-0.3, 0.6)],
        [Complex::new(0.2, -0.7), Complex::new(-0.8, -0.4)],
    ];
    paths.map(|path| {
        let quiet = noise(len, 7);
        (0..len)
            .map(|n| {
                let at = (n / up).checked_sub(1_000);
                let sample = |stream: usize| at.and_then(|at| streams[stream].get(at)).copied();
                let mixed = sample(0).unwrap_or_default() * path[0]
                    + sample(1).unwrap_or_default() * path[1];
                let turn = std::f64::consts::TAU * OFFSET_HZ * n as f64 / RATE;
                mixed * Complex::new(turn.cos() as f32, turn.sin() as f32) + quiet[n] * 1e-4
            })
            .collect()
    })
}

struct Run {
    reading: MimoLinkReading,
    events: Vec<serde_json::Value>,
    faults: ProcessorFaults,
}

fn run(lanes: &[Vec<Complex<f32>>]) -> Run {
    let bench = Bench::together("link", lanes.len(), RATE, BLOCK);
    let params = Params::new(MimoLinkParams {
        offset_hz: OFFSET_HZ,
        report_ms: 50,
    });
    let mut processor = MimoLinkProcessor::new(&bench.ctx(), &params).expect("build");
    let mut sink = Sink::new(MimoLinkParams::TYPE_ID, &[]);
    let mut events = Vec::new();
    for index in 0..lanes[0].len() / BLOCK {
        let views: Vec<&[Complex<f32>]> = lanes
            .iter()
            .map(|lane| &lane[index * BLOCK..(index + 1) * BLOCK])
            .collect();
        let tally =
            sink.run(|out| processor.process(&block(&views, index as u64 * 20_000_000), out));
        assert_eq!(tally.dropped_events, 0);
        if tally.events {
            let bytes = sink.events.as_ref().expect("room for events").as_slice();
            let batch: Vec<serde_json::Value> = serde_json::from_slice(bytes).expect("json");
            events.extend(batch);
        }
    }
    let reading = sink
        .report
        .as_ref()
        .and_then(Reading::get::<MimoLinkReading>)
        .cloned()
        .expect("a reading");
    Run {
        reading,
        events,
        faults: processor.faults(),
    }
}

#[test]
fn a_burst_over_two_lanes_comes_out_as_an_event_and_a_sounding() {
    let run = run(&heard(b"over two antennas"));
    assert_eq!(run.faults, ProcessorFaults::default());
    assert_eq!(run.events.len(), 1, "{:?}", run.reading);
    let event = &run.events[0];
    assert_eq!(event["kind"], "broadcast_data");
    let data: BroadcastData = serde_json::from_value(event["data"].clone()).expect("data");
    assert_eq!(data.bytes, b"over two antennas");
    assert_eq!(data.media_type, "text/plain");
    let reading = &run.reading;
    assert_eq!((reading.bursts, reading.lost), (1, 0));
    assert_eq!(reading.rank, Some(2));
    assert!(reading.condition_db.is_some_and(|db| db < 6.0));
    assert!(
        reading
            .snr_db
            .is_some_and(|snr| snr[0] > 15.0 && snr[1] > 15.0)
    );
    assert!(reading.offset_hz.is_some_and(|hz| hz.abs() < 50.0));
    assert_eq!(reading.gains_db.len(), 2);
    let status = reading.status();
    assert_eq!(status.readouts.len(), 11);
}

#[test]
fn every_length_of_payload_reads_back_from_its_event() {
    for len in [1, 2, 3, 4, 200] {
        let payload: Vec<u8> = (0..len).map(|index| (index * 7 + 250) as u8).collect();
        let mut events = Vec::with_capacity(EVENT_BYTES);
        assert!(write_event(&mut events, &payload));
        assert!(write_event(&mut events, b"second"));
        events.push(b']');
        let batch = sdrmm_wire::plugin::read_events(&events).expect("events");
        assert_eq!(batch.len(), 2);
        let both: Vec<serde_json::Value> = serde_json::from_slice(&events).expect("json");
        let data: BroadcastData = serde_json::from_value(both[0]["data"].clone()).expect("data");
        assert_eq!(data.bytes, payload);
        assert_eq!(data.media_type, "application/octet-stream");
    }
    let mut full = Vec::with_capacity(64);
    assert!(!write_event(&mut full, b"no room"));
    assert!(full.is_empty());
}

#[test]
fn silence_keeps_the_face_in_shape_and_a_wide_array_is_refused() {
    let quiet = vec![vec![Complex::new(0.0, 0.0); 15 * BLOCK]; 2];
    let run = run(&quiet);
    assert!(run.events.is_empty());
    assert_eq!(run.reading.bursts, 0);
    assert_eq!(run.reading.status().readouts.len(), 11);
    let wide = Bench::together("link", MAX_ANTENNAS + 1, RATE, BLOCK);
    let built = MimoLinkProcessor::new(&wide.ctx(), &Params::new(MimoLinkParams::default()));
    assert!(built.is_err());
    let slow = Bench::together("link", 2, 48_000.0, BLOCK);
    assert!(MimoLinkProcessor::new(&slow.ctx(), &Params::new(MimoLinkParams::default())).is_err());
    let off = MimoLinkParams {
        report_ms: 1,
        ..MimoLinkParams::default()
    };
    assert_eq!(off.problem(), Some("Report out of range"));
}
