use std::{
    f32::consts::TAU,
    time::{Duration, Instant},
};

use sdrmm_wire::ChannelParams;

use crate::drm::DrmMode;
use sdrmm_decoder::broadcast::latest_status;

use super::*;
use crate::{
    drm::coding::Qam,
    synth::{
        self,
        drm::{Config, defaults, multipath, music, talk, xhe},
    },
};
use sdrmm_decoder_test_support::{
    allocations::host_outputs, at_snr, complex_noise, realtime_budget,
};
use sdrmm_test_support::{measure_allocs, measure_growth};

fn settings(mode: DrmMode, bandwidth_hz: f64, service: Option<u8>) -> ChannelSettings {
    ChannelSettings {
        frequency_hz: 0.0,
        squelch: sdrmm_wire::Squelch::Off,
        params: ChannelParams::new(
            "drm",
            &DrmParams {
                mode,
                bandwidth_hz,
                service,
            },
        )
        .expect("drm settings"),
        blanker: Default::default(),
        if_filter: Default::default(),
    }
}

fn channel(mode: DrmMode, service: Option<u8>) -> DrmChannel {
    let bandwidth = if mode == DrmMode::Drm30 {
        20_000.0
    } else {
        100_000.0
    };
    DrmChannel::new(
        ChannelCtx::at(INPUT_RATE_HZ),
        settings(mode, bandwidth, service),
    )
    .expect("a DRM channel")
}

fn status(out: &ChannelOutputs) -> BroadcastStatus {
    latest_status(out).expect("a broadcast status")
}

fn run(channel: &mut DrmChannel, iq: &[Complex<f32>]) -> ChannelOutputs {
    let mut out = ChannelOutputs::default();
    for block in iq.chunks(9_973) {
        channel.process(block, &mut out);
        wait_for_media(channel);
    }
    let until = Instant::now() + Duration::from_secs(3);
    while channel.media.audio_frames < 20 && Instant::now() < until {
        channel.media.drain(&mut out);
        std::thread::sleep(Duration::from_millis(2));
    }
    channel.report(&mut out);
    out
}

fn wait_for_media(channel: &DrmChannel) {
    let until = Instant::now() + Duration::from_secs(1);
    while !channel.media.input_idle() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn two_services(mode: Robustness) -> Config {
    Config {
        occupancy: 5,
        msc: Qam::Q16,
        protection_lower: 1,
        short_interleave: true,
        services: vec![music(mode), talk()],
        ..defaults(mode)
    }
}

#[test]
fn a_mode_b_multiplex_names_its_services_and_plays_the_first() {
    let iq = synth::drm::signal(two_services(Robustness::B), 9).expect("a synthetic signal");
    let mut channel = channel(DrmMode::Auto, None);
    let out = run(&mut channel, &iq);
    let status = status(&out);
    assert!(status.locked, "{status:?}");
    assert_eq!(status.system, "drm30");
    assert_eq!(status.services.len(), 2, "{status:?}");
    assert_eq!(status.services[0].label, "Rust Wave");
    assert_eq!(status.services[1].label, "Rust Talk");
    assert_eq!(status.services[0].language.as_deref(), Some("eng"));
    assert_eq!(status.service_id, Some(0x00D7A1));
    assert_eq!(status.label.as_deref(), Some("Rust Wave"));
    assert_eq!(status.code_rate.as_deref(), Some("16-QAM 0.62"));
    assert!(
        status
            .text
            .as_deref()
            .is_some_and(|text| text.starts_with("Mode B · 20 kHz"))
    );
    assert_eq!(status.frames_bad, 0, "{status:?}");
    assert_eq!(status.data_groups_bad, 0, "{status:?}");
    assert!(status.audio_frames_ok > 10, "{status:?}");
    assert_eq!(status.audio_frames_bad, 0, "{status:?}");
    assert_eq!(
        status.dynamic_label.as_deref(),
        Some("Now playing: a 700 Hz test tone")
    );
    assert!(out.audio_pcm.iter().any(|sample| sample.abs() > 0.01));
}

#[test]
fn an_xhe_aac_service_plays_from_its_first_independent_frame() {
    let config = Config {
        services: vec![xhe()],
        ..defaults(Robustness::B)
    };
    let iq = synth::drm::signal(config, 12).expect("a synthetic signal");
    let mut channel = channel(DrmMode::Drm30, None);
    let out = run(&mut channel, &iq);
    let status = status(&out);
    assert!(status.locked, "{status:?}");
    assert_eq!(status.label.as_deref(), Some("Rust xHE"));
    assert!(
        status
            .text
            .as_deref()
            .is_some_and(|text| text.ends_with("xHE-AAC 38 kHz mono")),
        "{status:?}"
    );
    assert_eq!(status.frames_bad, 0, "{status:?}");
    assert!(status.audio_frames_ok > 10, "{status:?}");
    assert!(out.audio_pcm.iter().any(|sample| sample.abs() > 0.01));
}

#[test]
fn the_scope_sees_tight_16_qam_msc_cells() {
    let iq = synth::drm::signal(two_services(Robustness::B), 3).expect("a synthetic signal");
    let mut channel = channel(DrmMode::Drm30, None);
    let mut out = ChannelOutputs::default();
    out.symbols.set_wanted(true);
    for block in iq.chunks(9_973) {
        channel.process(block, &mut out);
    }
    let tap = &out.symbols;
    let layout = crate::drm::cells::Layout::new(Robustness::B, 5).expect("a mode B layout");
    let superframe = 3.0 * 15.0 * Robustness::B.symbol() as f64 / Robustness::B.rate_hz();
    assert_eq!(tap.plane, Some(sdrmm_wire::SymbolPlane::Carriers));
    assert_eq!(tap.reference.len(), 2 * 16);
    assert!(!tap.symbols.is_empty());
    assert!(tap.evm < 0.05, "EVM {}", tap.evm);
    assert!((tap.symbol_rate - layout.msc_cells as f64 / superframe).abs() < 1.0);
}

#[test]
fn choosing_a_service_switches_the_audio() {
    let iq = synth::drm::signal(two_services(Robustness::B), 6).expect("a synthetic signal");
    let mut channel = channel(DrmMode::Drm30, Some(1));
    let out = run(&mut channel, &iq);
    let status = status(&out);
    assert!(status.locked, "{status:?}");
    assert_eq!(status.service_id, Some(0x00D7A2));
    assert_eq!(status.label.as_deref(), Some("Rust Talk"));
    assert!(status.services[1].selected);
    assert!(status.audio_frames_ok > 10, "{status:?}");
    assert_eq!(status.dynamic_label, None);
}

#[test]
fn mode_a_survives_noise_offset_and_echoes_with_unequal_protection() {
    let config = Config {
        protection_higher: 0,
        protection_lower: 1,
        higher_bytes: 60,
        ..defaults(Robustness::A)
    };
    let clean = synth::drm::signal(config, 6).expect("a synthetic signal");
    let mut echoed = multipath(
        &clean,
        &[
            (0.0, Complex::new(1.0, 0.0)),
            (0.0011, Complex::new(0.0, 0.45)),
        ],
    );
    sdrmm_modem::synth::shift(&mut echoed, 137.0, INPUT_RATE_HZ);
    let iq = at_snr(&echoed, 26.0, 11);
    let mut channel = channel(DrmMode::Drm30, None);
    let out = run(&mut channel, &iq);
    let status = status(&out);
    assert!(status.locked, "{status:?}");
    assert_eq!(status.code_rate.as_deref(), Some("64-QAM 0.6"));
    assert!(
        (status.frequency_error_hz - 137.0).abs() < 3.0,
        "{status:?}"
    );
    assert!(status.audio_frames_ok > 5, "{status:?}");
    assert_eq!(status.audio_frames_bad, 0, "{status:?}");
}

fn displace_time_references(iq: &mut [Complex<f32>], mode: Robustness) {
    let oversample = (synth::drm::RATE_HZ / mode.rate_hz()) as usize;
    let (size, guard) = (mode.useful() * oversample, mode.guard() * oversample);
    let frame = mode.symbols() * (size + guard);
    let mut forward = sdrmm_dsp::math::fft::Transform::forward(size);
    let mut inverse = sdrmm_dsp::math::fft::Transform::inverse(size);
    let refs = mode.time_refs();
    for start in (0..iq.len() / frame).map(|index| index * frame) {
        let symbol = &mut iq[start..start + size + guard];
        let mut bins = symbol[guard..].to_vec();
        forward.process(&mut bins);
        for bin in &mut bins {
            *bin /= size as f32;
        }
        for (pair, &(k, _)) in refs.windows(2).zip(&refs[1..]) {
            if mode.frequency_phase(0, k).is_none() {
                let bin = &mut bins[k.rem_euclid(size as i32) as usize];
                let phase = TAU * f32::from(pair[0].1) / 1024.0;
                *bin = Complex::from_polar(bin.norm(), phase);
            }
        }
        inverse.process(&mut bins);
        symbol[guard..].copy_from_slice(&bins);
        symbol.copy_within(size..size + guard, 0);
    }
}

#[test]
fn mode_d_locks_when_time_references_stray_from_the_table() {
    let config = Config {
        sdc_robust: true,
        ..defaults(Robustness::D)
    };
    let mut clean = synth::drm::signal(config, 6).expect("a synthetic signal");
    displace_time_references(&mut clean, Robustness::D);
    let mut echoed = multipath(
        &clean,
        &[
            (0.0, Complex::new(1.0, 0.0)),
            (0.0024, Complex::new(-0.3, 0.5)),
        ],
    );
    sdrmm_modem::synth::shift(&mut echoed, -420.0, INPUT_RATE_HZ);
    let iq = at_snr(&echoed, 24.0, 3);
    let mut channel = channel(DrmMode::Drm30, None);
    let out = run(&mut channel, &iq);
    let status = status(&out);
    assert!(status.locked, "{status:?}");
    assert_eq!(status.label.as_deref(), Some("Rust Wave"));
    assert!(status.audio_frames_ok > 0, "{status:?}");
}

#[test]
fn drm_plus_decodes_with_noise_offset_and_echoes() {
    let clean = synth::drm::signal(defaults(Robustness::E), 6).expect("a synthetic signal");
    let mut echoed = multipath(
        &clean,
        &[
            (0.0, Complex::new(1.0, 0.0)),
            (0.00008, Complex::new(-0.4, 0.2)),
        ],
    );
    sdrmm_modem::synth::shift(&mut echoed, -1_234.0, INPUT_RATE_HZ);
    let iq = at_snr(&echoed, 22.0, 5);
    let mut channel = channel(DrmMode::Auto, None);
    let out = run(&mut channel, &iq);
    let status = status(&out);
    assert!(status.locked, "{status:?}");
    assert_eq!(status.system, "drm_plus");
    assert_eq!(status.code_rate.as_deref(), Some("16-QAM 0.5"));
    assert!(
        (status.frequency_error_hz + 1_234.0).abs() < 10.0,
        "{status:?}"
    );
    assert!(status.audio_frames_ok > 20, "{status:?}");
    assert_eq!(status.audio_frames_bad, 0, "{status:?}");
    assert!(out.audio_pcm.iter().any(|sample| sample.abs() > 0.01));
}

#[test]
fn a_burst_of_interference_surfaces_as_errors() {
    let mut iq = synth::drm::signal(two_services(Robustness::B), 7).expect("a synthetic signal");
    let start = iq.len() / 2;
    let burst = sdrmm_decoder_test_support::complex_noise(3, 2.0, 60_000);
    for (sample, noise) in iq[start..start + burst.len()].iter_mut().zip(burst) {
        *sample += noise;
    }
    let mut channel = channel(DrmMode::Drm30, None);
    let out = run(&mut channel, &iq);
    let status = status(&out);
    assert!(
        status.frames_bad > 0 || status.audio_frames_bad > 0,
        "{status:?}"
    );
}

#[test]
fn noise_never_locks() {
    let mut channel = channel(DrmMode::Auto, None);
    let iq = sdrmm_decoder_test_support::complex_noise(7, 0.5, 2 * INPUT_RATE_HZ as usize);
    never_locks(&mut channel, &iq);
}

#[test]
fn a_single_carrier_never_locks() {
    let mut channel = channel(DrmMode::Auto, None);
    never_locks(
        &mut channel,
        &vec![Complex::new(1.0, 0.0); 2 * INPUT_RATE_HZ as usize],
    );
}

fn never_locks(channel: &mut DrmChannel, iq: &[Complex<f32>]) {
    let mut out = ChannelOutputs::default();
    for block in iq.chunks(4_096) {
        out.reset();
        channel.process(block, &mut out);
        assert!(!latest_status(&out).is_some_and(|status| status.locked));
    }
}

#[test]
fn a_drifting_sample_clock_keeps_timing() {
    let clean = synth::drm::signal(defaults(Robustness::B), 8).expect("a synthetic signal");
    let iq = sdrmm_modem::synth::resample(&clean, INPUT_RATE_HZ, INPUT_RATE_HZ * (1.0 + 40e-6));
    let mut channel = channel(DrmMode::Drm30, None);
    let out = run(&mut channel, &iq);
    let status = status(&out);
    assert!(status.locked, "{status:?}");
    assert!(status.audio_frames_ok > 20, "{status:?}");
    assert_eq!(status.audio_frames_bad, 0, "{status:?}");
}

#[test]
fn every_robustness_mode_and_constellation_carries_fac_sdc_and_audio() {
    let cases = [
        (Robustness::A, 5, Qam::Q16, 1, false),
        (Robustness::A, 1, Qam::Q64, 2, true),
        (Robustness::B, 3, Qam::Q64, 0, true),
        (Robustness::B, 0, Qam::Q64, 3, false),
        (Robustness::C, 3, Qam::Q64, 1, false),
        (Robustness::C, 5, Qam::Q16, 0, true),
        (Robustness::D, 3, Qam::Q64, 1, true),
        (Robustness::D, 5, Qam::Q16, 1, false),
        (Robustness::E, 0, Qam::Q4, 1, false),
        (Robustness::E, 0, Qam::Q16, 3, false),
    ];
    for (mode, occupancy, msc, protection, short) in cases {
        let config = Config {
            occupancy,
            msc,
            protection_lower: protection,
            short_interleave: short,
            sdc_robust: occupancy % 2 == 1,
            ..defaults(mode)
        };
        let iq = synth::drm::signal(config, 6).expect("a synthetic signal");
        let mut channel = channel(
            if mode.plus() {
                DrmMode::DrmPlus
            } else {
                DrmMode::Drm30
            },
            None,
        );
        let out = run(&mut channel, &iq);
        let status = status(&out);
        let case = format!("{mode:?} {occupancy} {msc:?} {protection}");
        assert!(status.locked, "{case}: {status:?}");
        assert_eq!(channel.locked, Some(mode), "{case}");
        let fac = channel.receiver.fac.expect("a FAC");
        assert_eq!(fac.occupancy, occupancy, "{case}");
        assert_eq!(fac.msc, msc, "{case}");
        assert_eq!(fac.short_interleave, short && !mode.plus(), "{case}");
        assert_eq!(fac.service[0].map(|service| service.id), Some(0x00D7A1));
        assert_eq!(status.frames_bad, 0, "{case}: {status:?}");
        assert!(status.data_groups_ok > 0, "{case}: {status:?}");
        assert_eq!(status.data_groups_bad, 0, "{case}: {status:?}");
        assert!(status.audio_frames_ok > 0, "{case}: {status:?}");
        assert_eq!(status.audio_frames_bad, 0, "{case}: {status:?}");
        assert!(status.snr_db > 25.0, "{case}: {status:?}");
    }
}

const BLOCK: usize = 16_384;

/// Noise long enough for a locked channel to give its lock up.
fn silence() -> Vec<Complex<f32>> {
    complex_noise(7, 0.05, 3 * INPUT_RATE_HZ as usize)
}

/// What `channel` allocates reading `blocks` in those it reports nothing in, audio or none,
/// and the heap it holds once they are read that it did not hold before.
fn unreported(channel: &mut DrmChannel, blocks: &[Vec<Complex<f32>>]) -> (u64, i64) {
    let mut allocations = 0;
    let grown = measure_growth(|| {
        let mut out = host_outputs(BLOCK, INPUT_RATE_HZ);
        for block in blocks {
            out.reset();
            let block = measure_allocs(|| channel.process(block, &mut out));
            if out.events.is_empty() {
                allocations += block;
            }
        }
    });
    (allocations, grown)
}

#[test]
fn every_mode_is_read_twice_without_allocating() {
    let cases = [
        Config {
            protection_higher: 0,
            protection_lower: 1,
            higher_bytes: 60,
            ..defaults(Robustness::A)
        },
        two_services(Robustness::B),
        Config {
            occupancy: 5,
            msc: Qam::Q16,
            protection_lower: 0,
            short_interleave: true,
            ..defaults(Robustness::C)
        },
        Config {
            short_interleave: true,
            ..defaults(Robustness::D)
        },
        Config {
            msc: Qam::Q4,
            protection_lower: 1,
            sdc_robust: false,
            ..defaults(Robustness::E)
        },
        Config {
            services: vec![xhe()],
            ..defaults(Robustness::B)
        },
    ];
    for config in cases {
        let mode = config.mode;
        let mut iq = synth::drm::signal(config, 6).expect("a synthetic signal");
        iq.extend(silence());
        let blocks: Vec<Vec<Complex<f32>>> = iq.chunks(BLOCK).map(<[_]>::to_vec).collect();
        let ctx = ChannelCtx {
            input_rate: INPUT_RATE_HZ,
            largest_block: BLOCK,
        };
        let mut channel =
            DrmChannel::new(ctx, settings(DrmMode::Auto, 100_000.0, None)).expect("a DRM channel");
        let first = unreported(&mut channel, &blocks);
        assert_eq!(channel.locked, None, "{mode:?} kept its lock on noise");
        let again = unreported(&mut channel, &blocks);
        assert_eq!(channel.receiver.mode, mode);
        assert!(channel.receiver.audio_superframes > 0, "{mode:?} no audio");
        assert_eq!((first.0, again.0), (0, 0), "{mode:?} allocated");
        assert!(
            first.1 <= 0 && again.1 <= 0,
            "{mode:?} grew {first:?} {again:?}"
        );
    }
}

/// Feeds `channel` noise until it has given its lock up and starts a search with nothing
/// heard, where a channel just made stands.
fn search_afresh(channel: &mut DrmChannel) {
    let noise = silence();
    let mut out = ChannelOutputs::default();
    for block in noise.chunks(BLOCK) {
        out.reset();
        channel.process(block, &mut out);
    }
    assert_eq!(channel.locked, None);
    for block in noise.chunks(DECIMATION).cycle() {
        if channel.acquiring == 0 {
            break;
        }
        out.reset();
        channel.process(block, &mut out);
    }
}

#[test]
fn a_lock_after_another_mode_reads_as_a_channel_just_made_does() {
    let plus = synth::drm::signal(defaults(Robustness::E), 6).expect("a synthetic signal");
    let wave = synth::drm::signal(two_services(Robustness::B), 6).expect("a synthetic signal");
    let mut used = channel(DrmMode::Auto, None);
    assert!(status(&run(&mut used, &plus)).locked);
    assert_eq!(used.locked, Some(Robustness::E));
    search_afresh(&mut used);
    let mut made = channel(DrmMode::Auto, None);
    let read = |channel: &mut DrmChannel| {
        let status = status(&run(channel, &wave));
        let receiver = &channel.receiver;
        assert!(status.locked && status.audio_frames_ok > 10, "{status:?}");
        (
            (status.services, status.label, status.code_rate, status.text),
            (receiver.fac_ok, receiver.fac_bad),
            (receiver.sdc_ok, receiver.sdc_bad),
            (receiver.text.segments_ok, receiver.text.segments_bad),
            (receiver.logical_frames, receiver.audio_superframes),
            status.audio_frames_bad,
        )
    };
    assert_eq!(read(&mut used), read(&mut made));
}

#[test]
fn decoding_keeps_ahead_of_the_channel_rate() {
    let iq = synth::drm::signal(defaults(Robustness::B), 3).expect("a synthetic signal");
    let mut channel = channel(DrmMode::Auto, None);
    let mut out = ChannelOutputs::default();
    let started = Instant::now();
    for block in iq.chunks(16_384) {
        out.reset();
        channel.process(block, &mut out);
    }
    let elapsed = started.elapsed().as_secs_f64();
    let seconds = iq.len() as f64 / INPUT_RATE_HZ;
    assert!(
        elapsed < realtime_budget(seconds),
        "{seconds:.2} s of DRM took {elapsed:.2} s"
    );
}
