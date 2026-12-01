#![allow(clippy::unwrap_used, clippy::expect_used)]

use sdrmm_modem_test_support::ber::{
    catalog::{
        FULL_ERRORS, Tier,
        ble::{
            self, CODED_S2_AWGN, CODED_S2_GRID, CODED_S2_SEED, CODED_S8_AWGN, CODED_S8_GRID,
            CODED_S8_SEED, LE1M_AWGN, LE1M_GRID, LE1M_SEED,
        },
        wifi::{self, DSSS_AWGN, DSSS_GRID, DSSS_SEED, OFDM_AWGN, OFDM_GRID, OFDM_SEED},
    },
    impair::ChannelSpec,
    limits, perf,
    sweep::{self, Link},
};

use crate::baselines::{baseline_path, load_curve, sensitivity_at};

/// Bit error rate a packet curve's sensitivity is read at: a lost packet counts every bit, so
/// this is one lost packet in a hundred, the lowest rate every curve reaches on full counts.
const SENSITIVITY_BER: f64 = 1e-2;

type Row = (
    &'static str,
    fn() -> Link,
    &'static [f64],
    u64,
    &'static str,
    u64,
);

const ROWS: &[Row] = &[
    (
        "ble 1m",
        ble::le1m_link,
        LE1M_GRID,
        LE1M_SEED,
        LE1M_AWGN,
        ble::FULL_CAP,
    ),
    (
        "ble coded s2",
        ble::coded_s2_link,
        CODED_S2_GRID,
        CODED_S2_SEED,
        CODED_S2_AWGN,
        ble::FULL_CAP,
    ),
    (
        "ble coded s8",
        ble::coded_s8_link,
        CODED_S8_GRID,
        CODED_S8_SEED,
        CODED_S8_AWGN,
        ble::FULL_CAP,
    ),
    (
        "wifi dsss 1m",
        wifi::dsss_link,
        DSSS_GRID,
        DSSS_SEED,
        DSSS_AWGN,
        wifi::FULL_CAP,
    ),
    (
        "wifi ofdm 6m",
        wifi::ofdm_link,
        OFDM_GRID,
        OFDM_SEED,
        OFDM_AWGN,
        wifi::FULL_CAP,
    ),
];

#[test]
fn every_packet_link_round_trips_clean_at_high_ebn0() {
    for (name, link, ..) in ROWS {
        let ber = limits::measure_ber(&link(), &ChannelSpec::default(), 20.0, 0x0_9a11, 1, 1);
        assert!(ber == 0.0, "{name} floor {ber} at 20 dB Eb/N0");
    }
}

#[test]
fn every_committed_packet_curve_matches_its_baseline() {
    for (name, link, grid, seed, stem, cap) in ROWS {
        sweep::assert_prefix_matches(
            name,
            &link(),
            &ChannelSpec::default(),
            &Tier::full(grid, *seed, *cap),
            &load_curve(stem),
        );
    }
}

fn snr_at_sensitivity(link: fn() -> Link, stem: &str) -> f64 {
    let link = link();
    let bits = vec![true; link.bits_per_trial];
    let energy: f64 = (link.modulate)(&bits)
        .iter()
        .map(|x| f64::from(x.norm_sqr()))
        .sum();
    sensitivity_at(stem, SENSITIVITY_BER) - 10.0 * (energy / link.bits_per_trial as f64).log10()
}

#[test]
fn every_committed_packet_point_ran_to_its_error_target() {
    for (name, _, _, _, stem, cap) in ROWS {
        for point in load_curve(stem).points {
            assert!(
                point.trials < *cap,
                "{name} at {} dB was cut by the cap on {} errors",
                point.ebn0_db,
                point.errors
            );
        }
    }
}

#[test]
fn every_committed_packet_curve_reaches_its_sensitivity() {
    for (_, _, _, _, stem, _) in ROWS {
        sensitivity_at(stem, SENSITIVITY_BER);
    }
}

#[test]
fn coding_buys_long_range_its_margin() {
    let one = snr_at_sensitivity(ble::le1m_link, LE1M_AWGN);
    let s2 = snr_at_sensitivity(ble::coded_s2_link, CODED_S2_AWGN);
    let s8 = snr_at_sensitivity(ble::coded_s8_link, CODED_S8_AWGN);
    assert!(s2 < one - 3.0, "S2 {s2} dB vs 1M {one} dB");
    assert!(s8 < s2 - 2.0, "S8 {s8} dB vs S2 {s2} dB");
}

#[test]
#[ignore = "full sweep; nightly holds every committed packet curve over its whole grid"]
fn every_committed_packet_curve_holds_over_its_full_grid() {
    for (name, link, grid, seed, stem, cap) in ROWS {
        println!("--- {name}");
        let measured = sweep::measure_ber(
            &link(),
            &ChannelSpec::default(),
            grid,
            *seed,
            FULL_ERRORS,
            *cap,
        );
        sweep::assert_curve_matches(stem, &measured, &load_curve(stem));
    }
}

#[test]
#[ignore = "full sweep; run in release with SDRMM_WRITE_BASELINES=1 to rewrite the committed curves"]
fn write_all_packet_curves() {
    perf::require_baseline_write("packet BER curve");
    for (name, link, grid, seed, stem, cap) in ROWS {
        let curve = sweep::sweep_ber(
            &link(),
            &ChannelSpec::default(),
            grid,
            *seed,
            FULL_ERRORS,
            *cap,
        );
        for point in &curve.points {
            println!("{name} {:5.1} dB  BER {:.3e}", point.ebn0_db, point.rate());
        }
        let path = baseline_path(stem);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        sweep::save_json(&curve, &path).unwrap();
    }
}
