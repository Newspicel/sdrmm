use std::time::{Duration, Instant};

use sdrmm_wire::{ChannelAddr, StreamParams};

use super::*;
use crate::ws::spectrum::{Reduction, Source, SpectrumShare};

const WAIT: Duration = Duration::from_secs(5);

#[test]
fn a_ring_reads_back_oldest_first_once_full() {
    let mut ring = Ring::new(4);
    for value in 1..=6 {
        ring.push(Complex::new(value as f32, 0.0));
    }
    let mut out = vec![Complex::new(0.0, 0.0); 4];
    ring.oldest_first(&mut out);
    let seen: Vec<f32> = out.iter().map(|sample| sample.re).collect();
    assert_eq!(seen, [3.0, 4.0, 5.0, 6.0]);
}

#[test]
fn a_ring_is_not_ready_before_it_holds_a_whole_window() {
    let mut ring = Ring::new(4);
    ring.push(Complex::new(1.0, 0.0));
    assert!(!ring.ready());
    for _ in 0..3 {
        ring.push(Complex::new(0.0, 0.0));
    }
    assert!(ring.ready());
}

#[test]
fn a_tone_lands_in_the_bin_that_carries_its_frequency() {
    let mut ring = Ring::new(AUDIO_FFT);
    let bins = AUDIO_FFT / 2;
    for n in 0..AUDIO_FFT {
        let phase = std::f32::consts::TAU * 3000.0 * n as f32 / AUDIO_RATE;
        ring.push(Complex::new(phase.sin(), 0.0));
    }
    let mut rows = Rows::new(AUDIO_FFT, bins, true);
    rows.accumulate(&ring);
    let (_, _, _, quant) = rows.take();
    let peak = quant
        .iter()
        .enumerate()
        .max_by_key(|&(_, &level)| level)
        .map(|(bin, _)| bin)
        .expect("a quantized row has a peak");
    let hz = peak as f32 * (AUDIO_RATE / 2.0) / bins as f32;
    assert!((hz - 3000.0).abs() < 100.0, "peak landed at {hz} Hz");
}

#[test]
fn a_row_carries_every_window_between_two_frames() {
    let bins = AUDIO_FFT / 2;
    let mut rows = Rows::new(AUDIO_FFT, bins, true);
    for hz in [3000.0, 9000.0] {
        let mut ring = Ring::new(AUDIO_FFT);
        for n in 0..AUDIO_FFT {
            let phase = std::f32::consts::TAU * hz * n as f32 / AUDIO_RATE;
            ring.push(Complex::new(phase.sin(), 0.0));
        }
        rows.accumulate(&ring);
    }
    let (db_min, db_max, _, quant) = rows.take();
    let level = |hz: f32| {
        let bin = (hz / (AUDIO_RATE / 2.0) * bins as f32).round() as usize;
        f32::from(quant[bin]) / 255.0 * (db_max - db_min) + db_min
    };
    let quiet = level(6000.0);
    assert!(
        level(3000.0) > quiet + 20.0 && level(9000.0) > quiet + 20.0,
        "both tones survive the average: {} and {} against {quiet}",
        level(3000.0),
        level(9000.0)
    );
}

fn baseband() -> Reduction {
    let params = StreamParams {
        fps: 30,
        bins: 64,
        ..StreamParams::default()
    };
    let addr = ChannelAddr {
        device_set: 0,
        channel: 1,
    };
    Reduction::new(Source::Baseband(addr), params)
}

fn block(seq: u32) -> IqBlock {
    let samples: Vec<Complex<f32>> = (0..IQ_FFT)
        .map(|n| Complex::from_polar(1.0, n as f32 * 0.3))
        .collect();
    IqBlock {
        seq,
        timestamp: u64::from(seq) * IQ_FFT as u64,
        sample_rate: 48_000.0,
        center_hz: 0.0,
        samples: samples.into(),
    }
}

async fn eventually(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_derived_spectrum_is_reduced_once_for_every_client() {
    let share = Arc::new(SpectrumShare::default());
    let (blocks, _) = broadcast::channel(64);
    let mut first = share
        .join(baseband(), |publisher| {
            start_baseband(publisher, blocks.subscribe())
        })
        .expect("starts");
    let mut second = share
        .join(baseband(), |_| Err(std::io::Error::other("started twice")))
        .expect("joins the running reduction");
    assert_eq!(blocks.receiver_count(), 1, "one reduction reads the source");
    let mut seq = 0;
    let line = loop {
        seq += 1;
        blocks.send(block(seq)).expect("the reduction listens");
        tokio::time::sleep(Duration::from_millis(2)).await;
        if let Ok(line) = first.try_recv() {
            break line;
        }
        assert!(seq < 2_000, "no line came");
    };
    let shared = tokio::time::timeout(WAIT, second.recv())
        .await
        .expect("the second client hears it")
        .expect("a line");
    assert!(Arc::ptr_eq(&line, &shared), "both clients get the one line");
    assert_eq!(line.bins.len(), 64);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_derived_spectrum_stops_reading_when_its_last_client_leaves() {
    let share = Arc::new(SpectrumShare::default());
    let (blocks, _) = broadcast::channel::<IqBlock>(64);
    let first = share
        .join(baseband(), |publisher| {
            start_baseband(publisher, blocks.subscribe())
        })
        .expect("starts");
    let second = share.listen(&baseband()).expect("listens");
    drop(first);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(blocks.receiver_count(), 1, "one client still listens");
    drop(second);
    eventually("the reduction outlived its clients", || {
        blocks.receiver_count() == 0 && share.reductions() == 0
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_derived_spectrum_ends_for_its_clients_when_its_source_closes() {
    let share = Arc::new(SpectrumShare::default());
    let (blocks, _) = broadcast::channel::<IqBlock>(64);
    let mut lines = share
        .join(baseband(), |publisher| {
            start_baseband(publisher, blocks.subscribe())
        })
        .expect("starts");
    drop(blocks);
    let ended = tokio::time::timeout(WAIT, lines.recv())
        .await
        .expect("the client hears the end");
    assert!(matches!(ended, Err(broadcast::error::RecvError::Closed)));
    assert_eq!(share.reductions(), 0);
}
