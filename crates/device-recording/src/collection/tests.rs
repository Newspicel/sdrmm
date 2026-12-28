use std::{
    sync::{Arc, mpsc},
    time::Duration,
};

use sdrmm_device::{
    DeviceDriver, GapScope, LaneEvent, SinkItem, SinkRoom, Uncertainty,
    testing::assert_push_panic_faults,
};
use sdrmm_recorder::{CollectionArray, CollectionWriter, LaneMeta, SigmfWriter};
use sdrmm_wire::{ArrayGeometry, Coherence, DcArtifact, DeviceInfo, LaneKey};
use tempfile::TempDir;

use super::*;
use crate::RecordingDriver;

const RATE: f64 = 250_000.0;
const LANES: usize = 3;

#[derive(Debug, PartialEq)]
enum Seen {
    Samples {
        index: u64,
        samples: Vec<Complex<f32>>,
    },
    Event(LaneEvent),
}

fn value(lane: usize, i: usize) -> Complex<f32> {
    Complex::new(lane as f32 + 1.0, i as f32)
}

fn record(stem: &Path, build: impl FnOnce(&mut CollectionWriter)) {
    let lanes: Vec<LaneMeta> = (0..LANES)
        .map(|stream| LaneMeta {
            lane: LaneKey {
                device: "virtual:kraken5".to_owned(),
                stream: stream as u32,
            },
            center_hz: 100e6 + stream as f64 * 1e3,
        })
        .collect();
    let array = CollectionArray {
        node: "array".to_owned(),
        tier: Coherence::TimeSync,
        geometry: ArrayGeometry::default(),
        noise_source: NoiseSource::Isolated,
        retune_keeps_phase: true,
        dc_artifact: DcArtifact::Managed,
    };
    let mut writer = CollectionWriter::create(stem, &lanes, RATE, array).unwrap();
    build(&mut writer);
    writer.finalize().unwrap();
}

fn write(writer: &mut CollectionWriter, start: usize, n: usize) {
    let blocks: Vec<Vec<Complex<f32>>> = (0..LANES)
        .map(|lane| (start..start + n).map(|i| value(lane, i)).collect())
        .collect();
    let views: Vec<&[Complex<f32>]> = blocks.iter().map(Vec::as_slice).collect();
    writer.write(&views).unwrap();
}

fn open(dir: &Path, key: &str) -> Box<dyn SdrDevice> {
    let driver = RecordingDriver::new(Some(dir.to_path_buf()));
    let info = driver
        .probe()
        .into_iter()
        .find(|info| info.key == key)
        .unwrap();
    driver.open(&info).unwrap()
}

fn play(device: &mut dyn SdrDevice, samples: usize) -> Vec<Vec<Seen>> {
    let mut receivers = Vec::new();
    let sinks = (0..LANES)
        .map(|_| {
            let (tx, rx) = mpsc::channel();
            receivers.push(rx);
            RxSink::with_items(
                move |item| {
                    let seen = match item {
                        SinkItem::Samples { samples, index } => Seen::Samples {
                            index,
                            samples: samples.to_vec(),
                        },
                        SinkItem::Event(event) => Seen::Event(event),
                    };
                    let _ = tx.send(seen);
                },
                |err| panic!("playback failed: {err}"),
            )
        })
        .collect();
    device.rx_start(sinks).unwrap();
    let lanes = receivers
        .iter()
        .map(|rx| {
            let mut seen = Vec::new();
            let mut got = 0;
            while got < samples {
                let item = rx.recv_timeout(Duration::from_secs(5)).unwrap();
                if let Seen::Samples { samples, .. } = &item {
                    got += samples.len();
                }
                seen.push(item);
            }
            seen
        })
        .collect();
    device.rx_stop();
    lanes
}

fn samples_of(seen: &[Seen]) -> Vec<(u64, Complex<f32>)> {
    seen.iter()
        .flat_map(|item| match item {
            Seen::Samples { index, samples } => samples
                .iter()
                .enumerate()
                .map(|(i, s)| (index + i as u64, *s))
                .collect(),
            Seen::Event(_) => Vec::new(),
        })
        .collect()
}

fn events_of(seen: &[Seen]) -> Vec<LaneEvent> {
    seen.iter()
        .filter_map(|item| match item {
            Seen::Event(event) => Some(*event),
            Seen::Samples { .. } => None,
        })
        .collect()
}

#[test]
fn every_recording_faults_its_sinks_when_a_push_panics() {
    let dir = TempDir::new().unwrap();
    record(&dir.path().join("bank"), |writer| write(writer, 0, 1_000));
    let mut single = SigmfWriter::create(&dir.path().join("single"), RATE, 100e6, "test").unwrap();
    single.write_block(&[value(0, 0); 1_000]).unwrap();
    single.finalize().unwrap();
    let driver = RecordingDriver::new(Some(dir.path().to_path_buf()));
    let infos = driver.probe();
    assert_eq!(infos.len(), 2);
    for info in infos {
        let mut device = driver.open(&info).unwrap();
        assert_push_panic_faults(&info.key, device.as_mut());
    }
}

#[test]
fn a_collection_plays_as_a_multi_lane_device() {
    let dir = TempDir::new().unwrap();
    record(&dir.path().join("bank"), |writer| {
        write(writer, 0, 100);
        writer.gap(50).unwrap();
        write(writer, 100, 60);
    });
    let driver = RecordingDriver::new(Some(dir.path().to_path_buf()));
    let ids: Vec<String> = driver.probe().iter().map(DeviceInfo::id).collect();
    assert_eq!(
        ids,
        vec!["recording:bank"],
        "lane files hide behind their collection"
    );
    assert!(driver.resolve("bank").is_some());

    let mut device = open(dir.path(), "bank");
    let caps = device.capabilities();
    assert_eq!(caps.rx_streams, 3);
    assert_eq!(caps.coherence, Coherence::TimeSync);
    assert_eq!(caps.noise_source, NoiseSource::Replayed);
    assert_eq!(caps.dc_artifact, DcArtifact::Managed);
    assert!(caps.retune_keeps_phase);
    assert!(caps.per_stream.tuning);
    assert_eq!(caps.sample_rates, vec![RATE]);
    assert_eq!(device.in_flight_samples(), 0);
    let settings = device.settings().clone();
    assert_eq!(settings.center_hz, Some(100e6));
    assert_eq!(settings.streams[2].center_hz, Some(100.002e6));
    assert!(
        device
            .apply(&DeviceSettings {
                center_hz: Some(101e6),
                ..DeviceSettings::default()
            })
            .is_err()
    );
    assert!(device.rx_start(vec![RxSink::new(|_, _| {})]).is_err());

    let lanes = play(device.as_mut(), 160);
    for (lane, seen) in lanes.iter().enumerate() {
        let samples = samples_of(seen);
        let expected: Vec<(u64, Complex<f32>)> = (0..160)
            .map(|i| {
                let index = if i < 100 { i } else { i + 50 };
                (index as u64, value(lane, i))
            })
            .collect();
        assert_eq!(samples, expected, "lane {lane}");
    }
}

#[test]
fn recorded_noise_windows_come_back_as_marks() {
    let dir = TempDir::new().unwrap();
    record(&dir.path().join("cal"), |writer| {
        write(writer, 0, 80);
        writer.noise(20, 40).unwrap();
        writer
            .retuned(&[101e6, 101e6, 101e6], "2026-09-28T12:00:00Z")
            .unwrap();
        write(writer, 80, 20);
    });
    let mut device = open(dir.path(), "cal");
    let lanes = play(device.as_mut(), 100);
    for (lane, seen) in lanes.iter().enumerate() {
        assert_eq!(
            events_of(seen),
            vec![
                LaneEvent::Mark {
                    at: 20,
                    mark: LaneMark::NoiseSource {
                        on: true,
                        in_flight: 0
                    }
                },
                LaneEvent::Mark {
                    at: 60,
                    mark: LaneMark::NoiseSource {
                        on: false,
                        in_flight: 0
                    }
                },
                LaneEvent::Mark {
                    at: 80,
                    mark: LaneMark::Shifted {
                        by_hz: 1e6 - lane as f64 * 1e3
                    }
                },
                LaneEvent::Mark {
                    at: 80,
                    mark: LaneMark::Retuned { in_flight: 0 }
                },
            ]
        );
    }
}

#[test]
fn a_retune_shifts_the_lanes_it_moved_after_the_gap_it_took() {
    let dir = TempDir::new().unwrap();
    let start = [100e6, 100.001e6, 100.002e6];
    let moved = [101e6, 100.001e6, 100.002e6];
    record(&dir.path().join("hop"), |writer| {
        write(writer, 0, 50);
        writer.gap(30).unwrap();
        writer.retuned(&moved, "2026-09-28T12:00:00Z").unwrap();
        write(writer, 50, 50);
        writer.retuned(&moved, "2026-09-28T12:00:01Z").unwrap();
        write(writer, 100, 50);
        writer.retuned(&start, "2026-09-28T12:00:02Z").unwrap();
        write(writer, 150, 50);
    });
    let mut device = open(dir.path(), "hop");
    let before = device.settings().clone();
    let lanes = play(device.as_mut(), 200);
    assert_eq!(*device.settings(), before);
    let retuned = |at| LaneEvent::Mark {
        at,
        mark: LaneMark::Retuned { in_flight: 0 },
    };
    let shifted = |at, by_hz| LaneEvent::Mark {
        at,
        mark: LaneMark::Shifted { by_hz },
    };
    assert_eq!(
        events_of(&lanes[0]),
        [
            shifted(80, 1e6),
            retuned(80),
            retuned(130),
            shifted(180, 0.0),
            retuned(180)
        ]
    );
    for lane in &lanes[1..] {
        assert_eq!(events_of(lane), [80, 130, 180].map(retuned));
    }
}

#[test]
fn every_lane_is_told_when_the_collection_ends() {
    let dir = TempDir::new().unwrap();
    record(&dir.path().join("short"), |writer| {
        write(writer, 0, 60);
        writer.noise(10, 20).unwrap();
    });
    let mut device = open(dir.path(), "short");
    let mut receivers = Vec::new();
    let sinks = (0..LANES)
        .map(|_| {
            let (tx, rx) = mpsc::channel();
            receivers.push(rx);
            RxSink::with_items(
                move |item| {
                    if let SinkItem::Event(event) = item {
                        let _ = tx.send(event);
                    }
                },
                |err| panic!("playback failed: {err}"),
            )
        })
        .collect();
    device.rx_start(sinks).unwrap();
    for rx in &receivers {
        let events: Vec<LaneEvent> =
            std::iter::from_fn(|| rx.recv_timeout(Duration::from_secs(5)).ok())
                .take(3)
                .collect();
        assert_eq!(
            events.last(),
            Some(&LaneEvent::Mark {
                at: 60,
                mark: LaneMark::Ended
            })
        );
    }
    device.rx_stop();
}

#[test]
fn a_recorded_realignment_unsettles_only_the_lanes_it_moved() {
    let dir = TempDir::new().unwrap();
    record(&dir.path().join("moved"), |writer| {
        writer.offsets(&[0, 5, 9]).unwrap();
        write(writer, 0, 100);
        writer.offsets(&[0, 7, 9]).unwrap();
        write(writer, 100, 100);
    });
    let mut device = open(dir.path(), "moved");
    let lanes = play(device.as_mut(), 200);
    assert_eq!(
        events_of(&lanes[1]),
        vec![LaneEvent::Uncertain {
            at: 100,
            error: 2,
            scope: GapScope::Lane,
            cause: Uncertainty::Unaligned,
        }]
    );
    assert!(events_of(&lanes[0]).is_empty());
    assert!(events_of(&lanes[2]).is_empty());
}

#[test]
fn accelerated_playback_hands_over_pieces_a_capture_ring_can_hold() {
    let dir = TempDir::new().unwrap();
    let piece = (RATE * BLOCK_SECS) as usize;
    let stem = dir.path().join("fast");
    record(&stem, |writer| write(writer, 0, piece * 16));
    let mut device = CollectionPlayback::open_at_speed(&stem, 8.0).unwrap();
    let mut receivers = Vec::new();
    let sinks = (0..LANES)
        .map(|_| {
            let (tx, rx) = mpsc::channel();
            receivers.push(rx);
            RxSink::new(move |samples: &[Complex<f32>], _| {
                let _ = tx.send(samples.len());
            })
            .with_room(Arc::new(SinkRoom::new(piece * 2)))
        })
        .collect();
    device.rx_start(sinks).unwrap();
    for rx in &receivers {
        let mut got = 0;
        while got < piece * 16 {
            let len = rx.recv_timeout(Duration::from_secs(2)).unwrap();
            assert!(len <= piece, "a real-time piece at a time, got {len}");
            got += len;
        }
    }
    device.rx_stop();
}

#[test]
fn every_lane_waits_for_the_fullest_sink() {
    let dir = TempDir::new().unwrap();
    let piece = (RATE * BLOCK_SECS) as usize;
    record(&dir.path().join("held"), |writer| {
        write(writer, 0, piece * 3);
    });
    let mut device = open(dir.path(), "held");
    let rooms: Vec<Arc<SinkRoom>> = (0..LANES)
        .map(|lane| Arc::new(SinkRoom::new(if lane == 1 { 0 } else { piece * 3 })))
        .collect();
    let mut receivers = Vec::new();
    let sinks = rooms
        .iter()
        .map(|room| {
            let (tx, rx) = mpsc::channel();
            receivers.push(rx);
            let taken = room.clone();
            RxSink::new(move |samples: &[Complex<f32>], _| {
                taken.took(samples.len());
                let _ = tx.send(samples.len());
            })
            .with_room(room.clone())
        })
        .collect();
    device.rx_start(sinks).unwrap();
    for rx in &receivers {
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
    }
    rooms[1].freed(piece);
    for rx in &receivers {
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), piece);
    }
    assert!(
        receivers[0]
            .recv_timeout(Duration::from_millis(200))
            .is_err()
    );
    device.rx_stop();
}

#[test]
fn a_retuned_collection_shows_each_lane_at_the_center_in_force() {
    let dir = TempDir::new().unwrap();
    record(&dir.path().join("bank"), |writer| {
        write(writer, 0, 100);
        writer
            .retuned(&[88e6, 88.1e6, 88.2e6], "2026-09-28T12:00:00Z")
            .unwrap();
        write(writer, 100, 100);
    });
    let mut device = open(dir.path(), "bank");
    let shown = |device: &dyn SdrDevice| -> Vec<(Option<u32>, sdrmm_wire::ReadoutValue)> {
        device
            .readouts()
            .unwrap()
            .into_iter()
            .map(|readout| (readout.stream, readout.value))
            .collect()
    };
    let at = |stream: u32, center_hz: f64| (Some(stream), recorded_center(center_hz).value);
    assert_eq!(
        shown(device.as_ref()),
        [at(0, 100e6), at(1, 100.001e6), at(2, 100.002e6)]
    );

    play(device.as_mut(), 200);

    assert_eq!(
        shown(device.as_ref()),
        [at(0, 88e6), at(1, 88.1e6), at(2, 88.2e6)]
    );
}
