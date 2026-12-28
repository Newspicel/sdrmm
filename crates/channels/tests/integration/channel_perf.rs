#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::{Duration, Instant};

use num_complex::Complex;
use sdrmm_decoder::{Channel, ChannelCtx, ChannelOutputs, Tally};
use sdrmm_modem_test_support::ber::perf::{
    CALIBRATION_BENCH, PerfBaseline, REGRESSION_FRACTION, compare_perf, host_id, load_baselines,
    missing_host_baseline, rows_for_host, save_baselines,
};
use sdrmm_test_support::{assert_no_alloc, measure_throughput, measure_throughput_over};

use sdrmm_wire::{ChannelParams, ChannelSettings};

use sdrmm_channels::AirtimeSpan;

use sdrmm_channels::{HrptParams, LrptMode, LrptParams};

use sdrmm_channels::BleLink;

use sdrmm_channels::BleParams;

use sdrmm_channels::IsmSurveyParams;

use sdrmm_channels::RemoteIdLink;

use sdrmm_channels::RemoteIdParams;

use sdrmm_channels::WifiOccupancyParams;

const BLOCK: usize = 2_048;
const SURVEY_SECONDS: f64 = 0.1;
const BATCH_ITERS: u64 = 20;
const NOISE_AMPLITUDE: f32 = 0.1;
/// Past this many times real time a timed batch lasts microseconds, so its figure is the
/// timer's and the scheduler's rather than the channel's. Such rows are printed, not gated.
const GATED_REALTIME_CEILING: f64 = 100_000.0;
/// How long a gated row's timed batches run in all, so one burst of a neighbour on a shared
/// runner cannot slow every batch of a fast row.
const TIMED_SPAN: Duration = Duration::from_millis(100);
const RECORD_COMMAND: &str = "cargo test -p sdrmm-channels --release --test integration -- \
     --ignored --exact channel_perf::write_perf_baseline";

struct Row {
    type_id: String,
    input_rate_hz: f64,
    msamples_per_s: f64,
    realtime_factor: f64,
}

fn searching_signal(rate: f64) -> Vec<Complex<f32>> {
    let len = (rate * SURVEY_SECONDS) as usize;
    let mut iq = vec![Complex::new(0.0f32, 0.0); len.max(BLOCK)];
    sdrmm_modem::synth::add_noise(&mut iq, 0x5EED, NOISE_AMPLITUDE);
    iq
}

fn drive(rx: &mut dyn Channel, iq: &[Complex<f32>], outputs: &mut ChannelOutputs) {
    drive_counted(rx, iq, outputs, &mut Tally::default());
}

/// Drives `iq` through `rx`, adding what each block booked lost to `lost`.
fn drive_counted(
    rx: &mut dyn Channel,
    iq: &[Complex<f32>],
    outputs: &mut ChannelOutputs,
    lost: &mut Tally,
) {
    for block in iq.chunks(BLOCK) {
        outputs.reset();
        rx.process(block, outputs);
        *lost += outputs.losses();
    }
}

/// Weak-signal channels hand whole slots to a decode thread. The survey feeds them short
/// batches, so the best one runs before a slot is handed over and times the DSP thread alone,
/// not a copy that waits on a free buffer or a worker sharing its core.
fn survey() -> Vec<Row> {
    let mut rows = Vec::new();
    for descriptor in sdrmm_decoder::descriptors() {
        let settings = sdrmm_decoder::default_settings(&descriptor.type_id)
            .expect("every registered channel has defaults");
        let rate = descriptor.input_rate_hz;
        let ctx = ChannelCtx::at(rate);
        let mut rx = sdrmm_decoder::create(ctx, &settings)
            .unwrap_or_else(|error| panic!("{} cannot be measured: {error}", descriptor.type_id));
        let seconds = match descriptor.type_id.as_str() {
            "stanag" => 4.0,
            _ => SURVEY_SECONDS,
        };
        let mut iq = vec![Complex::new(0.0, 0.0); ((rate * seconds) as usize).max(BLOCK)];
        sdrmm_modem::synth::add_noise(&mut iq, 0x5EED, NOISE_AMPLITUDE);
        let mut outputs = ChannelOutputs::default();
        drive(rx.as_mut(), &iq, &mut outputs);
        let start = Instant::now();
        drive(rx.as_mut(), &iq, &mut outputs);
        let span = timed_span(seconds, start.elapsed().as_secs_f64());
        let msamples_per_s = measure_throughput_over(
            if seconds > 1.0 { 1 } else { BATCH_ITERS },
            iq.len() as u64,
            span,
            || {
                drive(rx.as_mut(), &iq, &mut outputs);
            },
        );
        rows.push(Row {
            type_id: descriptor.type_id.clone(),
            input_rate_hz: rate,
            msamples_per_s,
            realtime_factor: msamples_per_s * 1e6 / rate,
        });
    }
    rows
}

/// [`TIMED_SPAN`] for a row whose one pass over `seconds` of input runs below the
/// [`GATED_REALTIME_CEILING`]. A faster row keeps its five short batches, so a weak-signal
/// channel's batches stay inside one decode slot.
fn timed_span(seconds: f64, one_pass: f64) -> Duration {
    if seconds / one_pass < GATED_REALTIME_CEILING {
        TIMED_SPAN
    } else {
        Duration::ZERO
    }
}

#[test]
fn only_a_gated_row_times_over_the_span() {
    assert_eq!(timed_span(0.1, 40e-6), TIMED_SPAN);
    assert_eq!(timed_span(4.0, 1e-3), TIMED_SPAN);
    assert_eq!(timed_span(0.1, 1e-7), Duration::ZERO);
    assert_eq!(timed_span(0.1, 0.0), Duration::ZERO);
}

#[test]
#[ignore = "throughput survey; run in release: cargo test -p sdrmm-channels --release --test integration channel_perf:: -- --ignored --nocapture"]
fn survey_every_channel_search_path() {
    let committed = committed_baselines();
    assert!(
        committed.iter().any(|row| row.bench != CALIBRATION_BENCH),
        "{}",
        missing_host_baseline("channel throughput", RECORD_COMMAND)
    );
    if cfg!(debug_assertions) {
        eprintln!("skipping the survey: throughput is only meaningful in release");
        return;
    }
    let mut rows = survey();
    rows.sort_by(|a, b| a.realtime_factor.total_cmp(&b.realtime_factor));
    println!(
        "{:<18} {:>12} {:>14} {:>12}",
        "channel", "rate", "MS/s", "realtime"
    );
    for row in &rows {
        println!(
            "{:<18} {:>10.0} k {:>14.2} {:>11.1}x",
            row.type_id,
            row.input_rate_hz / 1e3,
            row.msamples_per_s,
            row.realtime_factor
        );
    }
    assert_eq!(rows.len(), sdrmm_decoder::descriptors().len());
    let measured = baselines(&rows);
    assert_eq!(
        committed
            .iter()
            .filter(|row| row.bench != CALIBRATION_BENCH)
            .count(),
        measured.len(),
        "registry changed: measure and review its performance budgets"
    );
    let changes = compare_perf(&measured, &gated(&committed), REGRESSION_FRACTION).unwrap_or_else(
        |regressions| {
            panic!(
                "channel throughput regressed more than {:.0}% after host calibration: \
                 {regressions:#?}",
                100.0 * REGRESSION_FRACTION
            )
        },
    );
    for change in changes {
        println!(
            "{}: {:+.1}% calibrated",
            change.bench,
            change.change_fraction * 100.0
        );
    }
}

fn gated(committed: &[PerfBaseline]) -> Vec<PerfBaseline> {
    committed
        .iter()
        .filter(|row| {
            row.bench == CALIBRATION_BENCH || row.realtime_factor < GATED_REALTIME_CEILING
        })
        .cloned()
        .collect()
}

fn baseline_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("baselines/channel_perf")
        .join(format!("{}.json", host_id()))
}

fn committed_baselines() -> Vec<PerfBaseline> {
    let path = baseline_path();
    if !path.exists() {
        return Vec::new();
    }
    rows_for_host(&load_baselines(&path).expect("committed channel throughput baselines"))
}

fn baselines(rows: &[Row]) -> Vec<PerfBaseline> {
    rows.iter()
        .map(|row| PerfBaseline {
            bench: row.type_id.clone(),
            msamples_per_s: row.msamples_per_s,
            realtime_factor: row.realtime_factor,
            config: format!(
                "noise including deferred decode slots, {:.0} Hz, {BLOCK} sample blocks",
                row.input_rate_hz
            ),
            host: host_id(),
        })
        .collect()
}

#[test]
#[ignore = "rewrites the committed baseline; run explicitly in release"]
#[expect(
    clippy::manual_assert,
    reason = "assert! on cfg! trips assertions_on_constants"
)]
fn write_perf_baseline() {
    if cfg!(debug_assertions) {
        panic!("measure baselines in release");
    }
    let path = baseline_path();
    std::fs::create_dir_all(path.parent().expect("baseline directory")).expect("directory");
    save_baselines(&path, &baselines(&survey())).expect("write baseline");
}

#[test]
fn the_cw_skimmer_allocates_nothing_while_it_searches_an_empty_band() {
    let settings = sdrmm_decoder::default_settings("cw_skimmer").expect("settings");
    let descriptor = sdrmm_decoder::descriptors()
        .into_iter()
        .find(|descriptor| descriptor.type_id == "cw_skimmer")
        .expect("descriptor");
    let rate = descriptor.input_rate_hz;
    let mut rx = sdrmm_decoder::create(ChannelCtx::at(rate), &settings).expect("receiver");
    let mut iq = vec![Complex::new(0.0, 0.0); (rate as usize).max(BLOCK)];
    sdrmm_modem::synth::add_noise(&mut iq, 0x5EED, NOISE_AMPLITUDE);
    let mut outputs = ChannelOutputs::default();
    for _ in 0..4 {
        drive(rx.as_mut(), &iq, &mut outputs);
    }
    assert_no_alloc("cw_skimmer", || drive(rx.as_mut(), &iq, &mut outputs));
}

#[test]
fn the_stanag_identifier_allocates_nothing_while_it_analyses_windows() {
    let settings = sdrmm_decoder::default_settings("stanag").expect("settings");
    let rate = sdrmm_decoder::input_rate(&settings.params);
    let mut rx = sdrmm_decoder::create(ChannelCtx::at(rate), &settings).expect("receiver");
    let mut iq = vec![Complex::new(0.0, 0.0); (rate * 3.0) as usize];
    sdrmm_modem::synth::add_noise(&mut iq, 0x5EED, NOISE_AMPLITUDE);
    let mut outputs = ChannelOutputs::default();
    let mut lost = Tally::default();
    drive_counted(rx.as_mut(), &iq, &mut outputs, &mut lost);
    assert_no_alloc("stanag", || {
        drive_counted(rx.as_mut(), &iq, &mut outputs, &mut lost);
    });
    assert!(outputs.events.is_empty());
    assert_eq!(lost.rejected(), 0);
}

#[test]
fn analog_channels_allocate_nothing_after_warmup_and_exceed_realtime() {
    for type_id in ["am", "nfm", "wfm", "ssb"] {
        let settings = sdrmm_decoder::default_settings(type_id).expect("settings");
        let descriptor = sdrmm_decoder::descriptors()
            .into_iter()
            .find(|descriptor| descriptor.type_id == type_id)
            .expect("descriptor");
        let rate = descriptor.input_rate_hz;
        let mut rx = sdrmm_decoder::create(ChannelCtx::at(rate), &settings).expect("receiver");
        let iq = searching_signal(rate);
        let mut outputs = ChannelOutputs::default();
        for _ in 0..4 {
            drive(rx.as_mut(), &iq, &mut outputs);
        }
        assert_no_alloc(type_id, || drive(rx.as_mut(), &iq, &mut outputs));
        let msps = measure_throughput(2, iq.len() as u64, || drive(rx.as_mut(), &iq, &mut outputs));
        assert!(
            msps * 1e6 / rate >= 2.0,
            "{type_id} fell below twice realtime: {msps} MS/s"
        );
    }
}

#[test]
fn lora_allocates_nothing_while_every_spreading_factor_searches() {
    let settings = sdrmm_decoder::default_settings("lora").expect("settings");
    let rate = sdrmm_decoder::input_rate(&settings.params);
    let mut rx = sdrmm_decoder::create(ChannelCtx::at(rate), &settings).expect("receiver");
    let iq = searching_signal(rate);
    let mut outputs = ChannelOutputs::default();
    for _ in 0..4 {
        drive(rx.as_mut(), &iq, &mut outputs);
    }
    assert_no_alloc("lora", || drive(rx.as_mut(), &iq, &mut outputs));
}

#[test]
fn gsm_allocates_nothing_while_it_tracks_a_quiet_cell() {
    use sdrmm_channels::synth::gsm::{Downlink, INPUT_RATE_HZ, block};
    let cell = Downlink {
        bsic: 0o60,
        first_frame: 51 * 16_900,
        frames: 16 * 51,
        system_information: vec![
            block("49061b2bd962f220013ec8070a156009b90000e81f461b"),
            block("31061c62f220013e6009b90000e81f732b2b2b2b2b2b2b"),
        ],
        blocks: Vec::new(),
        seed: 3,
    };
    let iq = cell.modulate();
    let settings = ChannelSettings {
        frequency_hz: 1_847_800_000.0,
        ..sdrmm_decoder::default_settings("gsm").expect("settings")
    };
    let mut rx = sdrmm_decoder::create(ChannelCtx::at(INPUT_RATE_HZ), &settings).expect("receiver");
    let mut outputs = ChannelOutputs::default();
    let (warmup, tracked) = iq.split_at(iq.len() / 2);
    let mut decoded = 0;
    let mut lost = Tally::default();
    for block in warmup.chunks(BLOCK) {
        outputs.reset();
        rx.process(block, &mut outputs);
        decoded += outputs.events.len();
        lost += outputs.losses();
    }
    assert_eq!(decoded, 2);
    assert_no_alloc("gsm", || {
        drive_counted(rx.as_mut(), tracked, &mut outputs, &mut lost);
    });
    assert_eq!(lost.rejected(), 0);
}

fn remote_id_settings(link: RemoteIdLink) -> ChannelSettings {
    ChannelSettings {
        params: ChannelParams::new(
            "remote_id",
            &RemoteIdParams {
                link,
                ..RemoteIdParams::default()
            },
        )
        .expect("remote_id settings"),
        ..sdrmm_decoder::default_settings("remote_id").expect("settings")
    }
}

fn aux_without_remote_id() -> Vec<u8> {
    let mut pdu = vec![0x47, 30, 9, 0x09, 6, 5, 4, 3, 2, 0xC1, 0x75, 0x0E];
    pdu.extend([19, 0xFF, 0x4C, 0x00, 0x02, 0x15]);
    pdu.extend(1..=14);
    pdu
}

fn busy_bluetooth(rate: f64, spread: bool) -> Vec<Complex<f32>> {
    use sdrmm_channels::synth::remote_id::{BlePhy, ext_adv_pdu};
    use sdrmm_modem::ble::transmit::rf_packet as bluetooth;
    let mut ibeacon = vec![0x42, 20, 6, 5, 4, 3, 2, 0xC1];
    ibeacon.extend([13, 0xFF, 0x4C, 0x00, 0x02, 0x15, 1, 2, 3, 4, 5, 6, 7, 8]);
    let mut bursts = vec![
        bluetooth(&ibeacon, 12, BlePhy::Le1m, rate),
        bluetooth(&ext_adv_pdu(8, BlePhy::CodedS8), 12, BlePhy::CodedS8, rate),
        bluetooth(&aux_without_remote_id(), 12, BlePhy::CodedS2, rate),
    ];
    if spread {
        let mut aux = bluetooth(&aux_without_remote_id(), 9, BlePhy::CodedS8, rate);
        sdrmm_modem::synth::shift(&mut aux, -6e6, rate);
        bursts.push(aux);
    }
    busy(bursts, rate)
}

fn busy_wifi(rate: f64) -> Vec<Complex<f32>> {
    use sdrmm_channels::synth::remote_id::{WifiPhy, build, dsss, ofdm};
    let source = [0x02, 1, 2, 3, 4, 5];
    let beacon = build::ordinary_beacon(source, "HomeNet");
    let data = build::data(source, &[0xAA; 300]);
    busy(
        vec![
            dsss(&beacon, WifiPhy::Dsss1m, false).unwrap(),
            dsss(&data, WifiPhy::Cck11m, true).unwrap(),
            ofdm(&beacon, 24),
            ofdm(&data, 6),
        ],
        rate,
    )
}

fn busy(bursts: Vec<Vec<Complex<f32>>>, rate: f64) -> Vec<Complex<f32>> {
    let gap = (200e-6 * rate) as usize;
    let mut iq = sdrmm_modem::synth::silence(gap);
    for mut burst in bursts {
        sdrmm_modem::synth::scale(&mut burst, 0.3);
        iq.append(&mut burst);
        iq.extend(sdrmm_modem::synth::silence(gap));
    }
    sdrmm_modem::synth::add_noise(&mut iq, 0xB05E, 0.02);
    iq
}

#[test]
fn remote_id_allocates_nothing_on_a_busy_channel_without_remote_id() {
    for link in [
        RemoteIdLink::Bluetooth,
        RemoteIdLink::BluetoothBand,
        RemoteIdLink::Wifi,
        RemoteIdLink::OcuSync,
    ] {
        let settings = remote_id_settings(link);
        let rate = sdrmm_decoder::input_rate(&settings.params);
        let mut rx = sdrmm_decoder::create(ChannelCtx::at(rate), &settings).expect("receiver");
        let iq = match link {
            RemoteIdLink::Wifi | RemoteIdLink::OcuSync => busy_wifi(rate),
            _ => busy_bluetooth(rate, link == RemoteIdLink::BluetoothBand),
        };
        let mut outputs = ChannelOutputs::default();
        drive(rx.as_mut(), &searching_signal(rate), &mut outputs);
        assert_no_alloc("remote_id busy", || drive(rx.as_mut(), &iq, &mut outputs));
        assert!(outputs.events.is_empty());
    }
}

#[test]
fn remote_id_allocates_nothing_while_every_link_searches() {
    for link in [
        RemoteIdLink::Bluetooth,
        RemoteIdLink::BluetoothBand,
        RemoteIdLink::Wifi,
        RemoteIdLink::OcuSync,
    ] {
        let settings = remote_id_settings(link);
        let rate = sdrmm_decoder::input_rate(&settings.params);
        let mut rx = sdrmm_decoder::create(ChannelCtx::at(rate), &settings).expect("receiver");
        let iq = searching_signal(rate);
        let mut outputs = ChannelOutputs::default();
        for _ in 0..4 {
            drive(rx.as_mut(), &iq, &mut outputs);
        }
        assert_no_alloc("remote_id", || drive(rx.as_mut(), &iq, &mut outputs));
    }
}

#[test]
fn ble_allocates_nothing_once_every_device_is_known() {
    for link in [BleLink::Channel, BleLink::Band] {
        let settings = ChannelSettings {
            params: ChannelParams::new("ble", &BleParams { link }).expect("ble settings"),
            ..sdrmm_decoder::default_settings("ble").expect("settings")
        };
        let rate = link.input_rate_hz();
        let mut rx = sdrmm_decoder::create(ChannelCtx::at(rate), &settings).expect("receiver");
        let iq = busy_bluetooth(rate, link == BleLink::Band);
        let mut outputs = ChannelOutputs::default();
        drive(rx.as_mut(), &iq, &mut outputs);
        assert_no_alloc("ble", || drive(rx.as_mut(), &iq, &mut outputs));
        assert!(outputs.events.is_empty());
    }
}

fn airtime_settings(type_id: &str, span: AirtimeSpan) -> ChannelSettings {
    let params = match type_id {
        "wifi_occupancy" => ChannelParams::new(
            "wifi_occupancy",
            &WifiOccupancyParams {
                span,
                ..WifiOccupancyParams::default()
            },
        )
        .expect("wifi_occupancy settings"),
        _ => ChannelParams::new(
            "ism_survey",
            &IsmSurveyParams {
                span,
                ..IsmSurveyParams::default()
            },
        )
        .expect("ism_survey settings"),
    };
    ChannelSettings {
        params,
        ..sdrmm_decoder::default_settings(type_id).expect("settings")
    }
}

#[test]
fn airtime_decoders_allocate_nothing_and_keep_up_at_every_span() {
    for type_id in ["wifi_occupancy", "ism_survey"] {
        for span in [AirtimeSpan::Mhz20, AirtimeSpan::Mhz40, AirtimeSpan::Mhz80] {
            let settings = airtime_settings(type_id, span);
            let rate = span.sample_rate_hz();
            let mut rx = sdrmm_decoder::create(ChannelCtx::at(rate), &settings).expect("receiver");
            let mut iq = busy_wifi(rate);
            iq.resize((rate * 0.02) as usize, Complex::new(0.0, 0.0));
            sdrmm_modem::synth::add_noise(&mut iq, 0x5EED, 0.02);
            let mut outputs = ChannelOutputs::default();
            for _ in 0..8 {
                drive(rx.as_mut(), &iq, &mut outputs);
            }
            assert_no_alloc(type_id, || drive(rx.as_mut(), &iq, &mut outputs));
            if cfg!(debug_assertions) {
                continue;
            }
            let msps =
                measure_throughput(4, iq.len() as u64, || drive(rx.as_mut(), &iq, &mut outputs));
            assert!(
                msps * 1e6 / rate >= 1.5,
                "{type_id} at {rate} Hz fell below 1.5x realtime: {msps} MS/s"
            );
        }
    }
}

#[test]
fn measurement_channels_allocate_nothing_between_reports() {
    for type_id in ["noise_figure", "per", "sid"] {
        let settings = sdrmm_decoder::default_settings(type_id).expect("settings");
        let rate = sdrmm_decoder::input_rate(&settings.params);
        let mut rx = sdrmm_decoder::create(ChannelCtx::at(rate), &settings).expect("receiver");
        let iq = searching_signal(rate);
        let mut outputs = ChannelOutputs::default();
        for _ in 0..2 {
            drive(rx.as_mut(), &iq, &mut outputs);
        }
        assert_no_alloc(type_id, || drive(rx.as_mut(), &iq, &mut outputs));
        assert!(outputs.events.is_empty(), "{type_id}");
    }
}

/// Drives `iq` past `primed` of its length, then measures to `until`, as a watched channel runs:
/// a viewer lets go of each live picture by the next block. Returns the redraws measured.
fn redraws_without_allocating(
    label: &str,
    rx: &mut dyn Channel,
    iq: &[Complex<f32>],
    (primed, until): (f64, f64),
) -> usize {
    let at = |share: f64| (iq.len() as f64 * share) as usize / BLOCK * BLOCK;
    let mut outputs = ChannelOutputs::default();
    drive(rx, &iq[..at(primed)], &mut outputs);
    let mut redraws = 0;
    assert_no_alloc(label, || {
        for block in iq[at(primed)..at(until)].chunks(BLOCK) {
            outputs.reset();
            rx.process(block, &mut outputs);
            redraws += outputs.video().len();
        }
    });
    assert!(
        outputs.images().is_empty(),
        "{label} finished inside the measure"
    );
    redraws
}

#[test]
fn watched_weather_passes_redraw_without_allocating() {
    let params = HrptParams::default();
    let settings = ChannelSettings {
        params: ChannelParams::new("hrpt", &params).expect("hrpt settings"),
        ..sdrmm_decoder::default_settings("hrpt").expect("settings")
    };
    let rate = sdrmm_decoder::input_rate(&settings.params);
    let mut rx = sdrmm_decoder::create(ChannelCtx::at(rate), &settings).expect("hrpt");
    let iq = sdrmm_channels::synth::hrpt::transmission(params.satellite, 80, rate, -8_000.0);
    let redraws = redraws_without_allocating("hrpt", rx.as_mut(), &iq, (0.35, 0.9));
    assert!(redraws >= 2, "hrpt redrew {redraws} times");

    let mode = LrptMode::Oqpsk72;
    let settings = ChannelSettings {
        params: ChannelParams::new("lrpt", &LrptParams { mode }).expect("lrpt settings"),
        ..sdrmm_decoder::default_settings("lrpt").expect("settings")
    };
    let rate = sdrmm_decoder::input_rate(&settings.params);
    let mut rx = sdrmm_decoder::create(ChannelCtx::at(rate), &settings).expect("lrpt");
    let iq = sdrmm_channels::synth::lrpt::transmission(mode, 12, rate);
    let redraws = redraws_without_allocating("lrpt", rx.as_mut(), &iq, (0.35, 0.9));
    assert!(redraws >= 2, "lrpt redrew {redraws} times");
}

#[test]
fn ism_sensors_allocate_nothing_while_listening_to_noise() {
    let settings = sdrmm_decoder::default_settings("ism").expect("settings");
    let rate = sdrmm_decoder::input_rate(&settings.params);
    let mut rx = sdrmm_decoder::create(ChannelCtx::at(rate), &settings).expect("receiver");
    let iq = searching_signal(rate);
    let mut outputs = ChannelOutputs::default();
    drive(rx.as_mut(), &iq, &mut outputs);
    assert_no_alloc("ism", || drive(rx.as_mut(), &iq, &mut outputs));
    assert!(outputs.events.is_empty());
}

#[test]
fn packet_decoders_allocate_nothing_while_listening_to_noise() {
    for type_id in ["aprs", "bss"] {
        let settings = sdrmm_decoder::default_settings(type_id).expect("settings");
        let rate = sdrmm_decoder::input_rate(&settings.params);
        let mut rx = sdrmm_decoder::create(ChannelCtx::at(rate), &settings).expect("receiver");
        let iq = searching_signal(rate);
        let mut outputs = ChannelOutputs::default();
        drive(rx.as_mut(), &iq, &mut outputs);
        assert_no_alloc(type_id, || drive(rx.as_mut(), &iq, &mut outputs));
        assert!(outputs.events.is_empty());
    }
}

#[test]
fn wmbus_allocates_nothing_while_listening_to_noise() {
    let settings = sdrmm_decoder::default_settings("wmbus").expect("settings");
    let rate = sdrmm_decoder::input_rate(&settings.params);
    let mut rx = sdrmm_decoder::create(ChannelCtx::at(rate), &settings).expect("receiver");
    let iq = searching_signal(rate);
    let mut outputs = ChannelOutputs::default();
    drive(rx.as_mut(), &iq, &mut outputs);
    assert_no_alloc("wmbus", || drive(rx.as_mut(), &iq, &mut outputs));
    assert!(outputs.events.is_empty());
}

#[test]
fn tetra_allocates_nothing_while_it_follows_an_idle_cell() {
    use sdrmm_channels::synth::tetra::{Cell, Downlink};
    let settings = sdrmm_decoder::default_settings("tetra").expect("settings");
    let rate = sdrmm_decoder::input_rate(&settings.params);
    let mut rx = sdrmm_decoder::create(ChannelCtx::at(rate), &settings).expect("receiver");
    let mut downlink = Downlink::new(Cell::default());
    for _ in 0..8 {
        downlink.idle();
    }
    for _ in 0..6 {
        downlink.sync();
        for _ in 0..71 {
            downlink.idle();
        }
    }
    let iq = downlink.modulate();
    let (warmup, rest) = iq.split_at(iq.len() / 2);
    let mut outputs = ChannelOutputs::default();
    let mut lost = Tally::default();
    drive_counted(rx.as_mut(), warmup, &mut outputs, &mut lost);
    assert_no_alloc("tetra", || {
        drive_counted(rx.as_mut(), rest, &mut outputs, &mut lost);
    });
    assert_eq!(lost.rejected(), 0);
}

#[test]
fn the_gps_receiver_allocates_nothing_while_it_tracks_and_searches() {
    let settings = sdrmm_decoder::default_settings("gnss").expect("settings");
    let rate = sdrmm_decoder::input_rate(&settings.params);
    let mut rx = sdrmm_decoder::create(ChannelCtx::at(rate), &settings).expect("receiver");
    let mut iq = vec![Complex::new(0.0, 0.0); (rate * 2.0) as usize];
    sdrmm_modem::synth::add_noise(&mut iq, 0x5EED, 0.5);
    for (prn, doppler, start) in [
        (3, -3_000.0, 100.0),
        (11, 1_500.0, 1_900.5),
        (22, 4_000.0, 777.2),
    ] {
        let satellite = sdrmm_channels::synth::gnss::satellite(prn, doppler, start, 2_000);
        for (sample, add) in iq.iter_mut().zip(satellite) {
            *sample += add * 0.05;
        }
    }
    let (warmup, steady) = iq.split_at(iq.len() / 2);
    let mut outputs = ChannelOutputs::default();
    for block in warmup.chunks(BLOCK) {
        rx.process(block, &mut outputs);
    }
    assert_eq!(outputs.events.len(), 3, "three satellites acquired");
    outputs.reset();
    assert_no_alloc("gnss", || drive(rx.as_mut(), steady, &mut outputs));
}
