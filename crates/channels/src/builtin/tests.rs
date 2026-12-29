use std::{collections::HashSet, f64::consts::TAU};

use num_complex::Complex;
use sdrmm_decoder::{
    AUDIO_RATE, ChannelCtx, ChannelError, ChannelFilter, ChannelFront, NativeChannel,
    audio_channels, channel_filter, create, default_settings, descriptor, descriptors,
    encoder::{EncoderError, EncoderParams, encoder},
    input_rate, occupied_band,
};
use sdrmm_wire::{
    CallGate, Capability, ChannelParams, ChannelSettings, EncoderInput, EventKind, KindView,
    Sideband,
};

use super::*;
use crate::{
    NfmChannel,
    am::AmParams,
    atv::{AtvColor, AtvParams},
    datv::DatvParams,
    nfm::NfmParams,
    ssb::SsbParams,
    wfm::WfmParams,
};
use sdrmm_decoder_test_support::settings;

fn default_params(type_id: &str) -> ChannelParams {
    ChannelParams::default_for(type_id).unwrap_or_else(|| panic!("unexpected type id {type_id}"))
}

#[test]
fn a_datv_input_rate_follows_its_symbol_rate() {
    let narrow = ChannelParams::new("datv", &DatvParams::default()).expect("datv settings");
    let wide = ChannelParams::new(
        "datv",
        &DatvParams {
            symbol_rate: 2_330_000.0,
            ..DatvParams::default()
        },
    )
    .expect("datv settings");
    assert_eq!(input_rate(&narrow), 2_000_000.0);
    assert_eq!(input_rate(&wide), 4_000_000.0);
    assert_eq!(
        input_rate(&ChannelParams::new("nfm", &NfmParams::default()).expect("nfm settings")),
        NfmChannel::descriptor().input_rate_hz
    );
}

#[test]
fn descriptor_lookup_matches_catalogue() {
    let catalogue = descriptors();
    for expected in &catalogue {
        assert_eq!(descriptor(&expected.type_id).as_ref(), Some(expected));
    }
    assert!(descriptor("unknown").is_none());
}

#[test]
fn only_protocols_the_identifier_recognizes_are_identifiable() {
    let identifiable = |kind: &str| descriptor(kind).is_some_and(|d| d.identifiable);
    for kind in [
        "nfm", "am", "wfm", "ssb", "dmr", "tetra", "pocsag", "adsb", "ft8",
    ] {
        assert!(identifiable(kind), "{kind}");
    }
    assert!(!identifiable("ident"));
    for descriptor in descriptors() {
        assert_eq!(
            descriptor.identifiable,
            !descriptor.signatures.is_empty(),
            "{}",
            descriptor.type_id
        );
    }
}

#[test]
fn every_descriptor_places_a_fresh_channel_where_its_decoder_does() {
    for d in descriptors() {
        let defaults = d.defaults.as_ref().expect("defaults");
        assert_eq!(
            d.band,
            occupied_band(&defaults.params).into(),
            "{}: descriptor band differs from its defaults' band",
            d.type_id
        );
    }
    let ssb = descriptor("ssb").expect("ssb");
    assert!(ssb.band.low_hz > 0.0, "usb sits above the carrier");
}

#[test]
fn every_descriptor_has_a_short_summary() {
    for d in descriptors() {
        assert!(!d.summary.is_empty(), "{} has no summary", d.type_id);
        assert!(d.summary.len() <= 60, "{} summary is too long", d.type_id);
    }
}

#[test]
fn every_descriptor_says_how_it_is_verified() {
    for d in descriptors() {
        assert_ne!(
            d.verification,
            sdrmm_wire::Verification::Unverified,
            "{} does not say how it is verified",
            d.type_id
        );
    }
}

#[test]
fn descriptors_are_unique_and_complete() {
    let all = descriptors();
    let ids: HashSet<&str> = all.iter().map(|d| d.type_id.as_str()).collect();
    assert_eq!(ids.len(), all.len());
    for d in &all {
        let (bandwidth, rate) = match d.type_id.as_str() {
            "nfm" => (12_500.0, 48_000.0),
            "selcall" | "dtmf" | "mdc1200" | "fleetsync" => (12_500.0, 48_000.0),
            "am" => (10_000.0, 48_000.0),
            "ssb" => (3_000.0, 48_000.0),
            "wfm" => (200_000.0, 240_000.0),
            "pocsag" => (12_500.0, 24_000.0),
            "flex" | "ermes" | "eot" | "mpt1327" => (12_500.0, 48_000.0),
            "sarsat" => (20_000.0, 24_000.0),
            "tetrapol" => (12_500.0, 48_000.0),
            "adsb" => (2_000_000.0, 2_400_000.0),
            "ais" => (25_000.0, 48_000.0),
            "aprs" | "bss" => (12_500.0, 48_000.0),
            "rtty" => (1_000.0, 8_000.0),
            "morse" => (400.0, 8_000.0),
            "cw_skimmer" => (24_000.0, 48_000.0),
            "navtex" => (600.0, 8_000.0),
            "acars" => (12_500.0, 24_000.0),
            "atv" => (1_500_000.0, 20_000_000.0),
            "sstv" => (1_600.0, 16_000.0),
            "dab" => (1_536_000.0, 2_048_000.0),
            "datv" => (449_550.0, 2_000_000.0),
            "dvbt" => (8_000_000.0, 64_000_000.0 / 7.0),
            "atsc" => (6_000_000.0, 4_500_000.0 * 684.0 / 286.0),
            "drm" => (100_000.0, 192_000.0),
            "hd_radio" => (
                1_092.0 * 1_488_375.0 / 4_096.0,
                1_536.0 * 1_488_375.0 / 4_096.0,
            ),
            "dmr" | "ysf" | "p25" | "p25p2" => (12_500.0, 48_000.0),
            "dstar" | "nxdn" | "dpmr" => (6_250.0, 48_000.0),
            "m17" => (9_000.0, 48_000.0),
            "edacs" => (25_000.0, 48_000.0),
            "ltr" => (12_500.0, 48_000.0),
            "tetra" => (25_000.0, 72_000.0),
            "ft8" | "ft4" | "wspr" | "msk144" | "q65" | "jt65" | "jt9" | "js8" | "fst4"
            | "fst4w" => (3_200.0, 12_000.0),
            "psk" => (650.0, 8_000.0),
            "freedv" => (1_400.0, 8_000.0),
            "ident" => (192_000.0, 240_000.0),
            "radio_clock" => (200.0, 2_000.0),
            "gnss" => (2_046_000.0, 2_048_000.0),
            "vor" => (24_000.0, 48_000.0),
            "ils" => (20_000.0, 48_000.0),
            "dsc" => (500.0, 8_000.0),
            "inmarsat_stdc" => (4_000.0, 12_000.0),
            "inmarsat_aero" => (18_000.0, 48_000.0),
            "vdl2" => (17_000.0, 100_000.0),
            "hfdl" => (6_000.0, 12_000.0),
            "iridium" => (50_000.0, 250_000.0),
            "dect" => (1_728_000.0, 2_304_000.0),
            "gsm" => (200_000.0, 1_625_000.0 / 3.0),
            "apt" => (40_000.0, 60_000.0),
            "lrpt" => (140_000.0, 288_000.0),
            "wenet" => (300_000.0, 921_416.0),
            "hrpt" => (2_400_000.0, 2_661_600.0),
            "goes_hrit" => (1_205_100.0, 1_854_000.0),
            "gk2a_lrit" => (192_000.0, 256_000.0),
            "wefax" => (1_600.0, 12_000.0),
            "same" => (12_500.0, 50_000.0),
            "radiosonde" => (20_000.0, 48_000.0),
            "horus" => (6_000.0, 8_000.0),
            "lora" => (125_000.0, 250_000.0),
            "remote_id" | "ble" => (2_000_000.0, 4_000_000.0),
            "wifi_occupancy" | "ism_survey" => (17_000_000.0, 20_000_000.0),
            "ism" => (240_000.0, 250_000.0),
            "wmbus" => (300_000.0, 400_000.0),
            "noise_figure" => (400_000.0, 500_000.0),
            "per" => (28_800.0, 96_000.0),
            "sid" => (42_000.0, 48_000.0),
            "stanag" => (3_400.0, 9_600.0),
            "uat" => (1_300_000.0, 2_083_334.0),
            other => panic!("unexpected type id {other}"),
        };
        assert_eq!(d.bandwidth_hz, bandwidth, "{}", d.type_id);
        assert_eq!(d.input_rate_hz, rate, "{}", d.type_id);
        assert!(!d.name.is_empty(), "{}", d.type_id);
        assert!(
            d.has_audio || !d.emits.is_empty() || d.has_video,
            "{} produces neither audio, decoder events nor video",
            d.type_id
        );
        assert_eq!(
            d.has_audio,
            matches!(
                d.type_id.as_str(),
                "nfm"
                    | "am"
                    | "ssb"
                    | "wfm"
                    | "atv"
                    | "dab"
                    | "datv"
                    | "drm"
                    | "hd_radio"
                    | "dvbt"
                    | "atsc"
                    | "dmr"
                    | "dstar"
                    | "ysf"
                    | "nxdn"
                    | "p25"
                    | "p25p2"
                    | "dpmr"
                    | "m17"
                    | "freedv"
                    | "dect"
                    | "edacs"
                    | "ltr"
            ),
            "{} audio flag does not match its mode class",
            d.type_id
        );
        assert_eq!(
            d.has_video,
            matches!(
                d.type_id.as_str(),
                "atv"
                    | "sstv"
                    | "datv"
                    | "dvbt"
                    | "atsc"
                    | "apt"
                    | "lrpt"
                    | "hrpt"
                    | "goes_hrit"
                    | "gk2a_lrit"
                    | "wefax"
                    | "wenet"
            ),
            "{} video flag does not match its mode class",
            d.type_id
        );
    }
}

fn may_be_unset(field: &sdrmm_wire::SettingField) -> bool {
    use sdrmm_wire::Control;
    field.fallback.is_some()
        || !field.when.is_empty()
        || match &field.control {
            Control::Number(spec) => spec.optional.is_some(),
            Control::Text { optional, .. } => *optional,
            Control::Choice { options } => options.iter().any(|option| option.value.is_null()),
            Control::Live { .. }
            | Control::List { .. }
            | Control::Preset { .. }
            | Control::SerialPort { .. } => true,
            Control::Toggle | Control::Lanes { .. } | Control::Numbers { .. } => false,
        }
}

#[test]
fn every_form_field_names_a_setting_its_defaults_carry() {
    for descriptor in descriptors() {
        let Some(defaults) = &descriptor.defaults else {
            panic!("{} has no defaults", descriptor.type_id);
        };
        let settings = &defaults.params.settings;
        for field in descriptor
            .settings
            .iter()
            .filter(|field| !may_be_unset(field))
        {
            assert!(
                sdrmm_wire::channel::lookup(settings, &field.key).is_some(),
                "{} form names {} which its settings lack",
                descriptor.type_id,
                field.key
            );
        }
        assert!(
            defaults.check_limits(&descriptor.settings).is_ok(),
            "{} defaults break their own form",
            descriptor.type_id
        );
    }
}

#[test]
fn every_emitted_kind_is_in_the_catalog() {
    let catalog = sdrmm_wire::catalog();
    for descriptor in descriptors() {
        for kind in &descriptor.emits {
            assert!(
                catalog.entry(kind).is_some(),
                "{} emits unknown {kind}",
                descriptor.type_id
            );
        }
    }
}

#[test]
fn every_view_hint_is_one_the_frontend_can_draw() {
    for entry in sdrmm_wire::catalog().entries() {
        for view in &entry.views {
            let fields = view.fields();
            match view {
                KindView::Table { columns, sort, .. } => {
                    let unique: std::collections::BTreeSet<_> = columns.iter().collect();
                    assert_eq!(unique.len(), columns.len(), "{} repeats", entry.kind);
                    assert!(
                        sort.as_ref()
                            .is_none_or(|sort| columns.contains(&sort.field)),
                        "{} sorts by a hidden column",
                        entry.kind
                    );
                }
                KindView::Meter { min, max, .. } => {
                    assert!(min < max, "{} meter range", entry.kind);
                }
                KindView::Trend { window_s, .. } => {
                    assert!(*window_s > 0, "{} trend window", entry.kind);
                }
                KindView::Picture => {
                    assert!(
                        entry.has(Capability::Picture),
                        "{} has no picture",
                        entry.kind
                    );
                }
            }
            assert!(
                matches!(view, KindView::Picture) || !fields.is_empty(),
                "{} view names no field",
                entry.kind
            );
        }
    }
}

#[test]
fn calls_follow_the_mode_class() {
    for d in descriptors() {
        let expected = match d.type_id.as_str() {
            "dmr" | "dstar" | "ysf" | "nxdn" | "p25" | "p25p2" | "dpmr" | "m17" | "freedv"
            | "tetra" | "edacs" | "ltr" | "mpt1327" => Some(CallGate::Frames),
            "nfm" | "am" | "ssb" | "dect" => Some(CallGate::Squelch),
            _ => None,
        };
        assert_eq!(d.calls, expected, "{}", d.type_id);
        assert_eq!(
            d.calls == Some(CallGate::Frames),
            d.emits.contains(&EventKind::DV),
            "{} gates calls by frames exactly when it emits digital voice",
            d.type_id
        );
        assert!(
            !d.emits.contains(&EventKind::CALL),
            "{} declares calls, which only the call tracker makes",
            d.type_id
        );
        if d.calls == Some(CallGate::Squelch) {
            assert!(
                d.has_audio,
                "{} gates calls by squelch without audio",
                d.type_id
            );
        }
    }
}

#[test]
fn audio_channels_matches_the_frames_each_mode_produces() {
    const LEN: usize = 96_000;
    for d in descriptors().into_iter().filter(|d| d.has_audio) {
        let params = default_params(&d.type_id);
        let channels = usize::from(audio_channels(&params));
        let ctx = ChannelCtx::at(d.input_rate_hz);
        let mut chan = create(ctx, &settings(params)).expect("builds");
        let audio = sdrmm_decoder_test_support::run_ragged(
            chan.as_mut(),
            &sdrmm_decoder_test_support::complex_noise(7, 0.5, LEN),
        );
        assert_eq!(
            audio.len() % channels,
            0,
            "{} emitted a partial sample frame",
            d.type_id
        );
        if d.calls == Some(CallGate::Frames) || d.emits.contains(&EventKind::named("broadcast")) {
            continue;
        }
        if d.type_id == "atv" && audio.is_empty() {
            continue;
        }
        let frames = audio.len() / channels;
        let expected = (LEN as f64 * f64::from(AUDIO_RATE) / d.input_rate_hz) as usize;
        assert!(
            frames <= expected && expected - frames < 200,
            "{} produced {frames} frames of {channels}-channel audio, expected ~{expected}",
            d.type_id
        );
    }
}

fn home_settings(type_id: &str) -> ChannelSettings {
    ChannelSettings {
        frequency_hz: default_settings(type_id).map_or(0.0, |defaults| defaults.frequency_hz),
        ..settings(default_params(type_id))
    }
}

#[test]
fn create_builds_every_registered_type() {
    for d in descriptors() {
        let ctx = ChannelCtx::at(d.input_rate_hz);
        let built = create(ctx, &home_settings(&d.type_id));
        assert!(built.is_ok(), "{}: {:?}", d.type_id, built.err());
    }
}

#[test]
fn create_rejects_mismatched_input_rate() {
    let ctx = ChannelCtx::at(96_000.0);
    let err = create(
        ctx,
        &settings(ChannelParams::new("nfm", &NfmParams::default()).expect("nfm settings")),
    );
    assert!(matches!(err, Err(ChannelError::InvalidSettings(_))));
}

#[test]
fn occupied_band_tracks_params_and_sideband() {
    assert_eq!(
        occupied_band(
            &ChannelParams::new(
                "nfm",
                &NfmParams {
                    bandwidth_hz: 25_000.0,
                    ..NfmParams::default()
                }
            )
            .expect("nfm settings")
        ),
        (-12_500.0, 12_500.0)
    );
    assert_eq!(
        occupied_band(
            &ChannelParams::new(
                "am",
                &AmParams {
                    bandwidth_hz: 8_000.0,
                    ..AmParams::default()
                }
            )
            .expect("am settings")
        ),
        (-4_000.0, 4_000.0)
    );
    assert_eq!(
        occupied_band(
            &ChannelParams::new(
                "ssb",
                &SsbParams {
                    sideband: Sideband::Usb,
                    bandwidth_hz: 10_000.0,
                }
            )
            .expect("ssb settings")
        ),
        (100.0, 10_000.0)
    );
    assert_eq!(
        occupied_band(
            &ChannelParams::new(
                "ssb",
                &SsbParams {
                    sideband: Sideband::Lsb,
                    bandwidth_hz: 10_000.0,
                }
            )
            .expect("ssb settings")
        ),
        (-10_000.0, -100.0)
    );
    assert_eq!(
        occupied_band(&ChannelParams::new("wfm", &WfmParams::default()).expect("wfm settings")),
        (-100_000.0, 100_000.0)
    );
    assert_eq!(
        occupied_band(
            &ChannelParams::new(
                "atv",
                &AtvParams {
                    color: AtvColor::Pal,
                    sound_subcarrier_hz: Some(5_500_000.0),
                    ..AtvParams::default()
                }
            )
            .expect("atv settings")
        ),
        (-750_000.0, 5_565_000.0)
    );
}

fn filter_rms(filter: &mut ChannelFilter, freq_norm: f64) -> f32 {
    let mut out = Vec::new();
    filter.process(
        &sdrmm_decoder_test_support::complex_tone(freq_norm, 8_192),
        &mut out,
    );
    let settled = &out[512..];
    (settled.iter().map(|v| f64::from(v.norm_sqr())).sum::<f64>() / settled.len() as f64).sqrt()
        as f32
}

#[test]
fn channel_filter_passes_in_channel_and_rejects_adjacent() {
    let mut f =
        channel_filter(&ChannelParams::new("nfm", &NfmParams::default()).expect("nfm settings"))
            .unwrap();
    let pass = filter_rms(&mut f, 1_000.0 / 48_000.0);
    assert!((0.9..1.05).contains(&pass), "in-channel rms {pass}");
    let mut f =
        channel_filter(&ChannelParams::new("nfm", &NfmParams::default()).expect("nfm settings"))
            .unwrap();
    let reject = filter_rms(&mut f, 15_000.0 / 48_000.0);
    assert!(reject < 0.01, "adjacent leak rms {reject}");

    let ssb = ChannelParams::new("ssb", &SsbParams::default()).expect("ssb settings");
    let mut f = channel_filter(&ssb).unwrap();
    let pass = filter_rms(&mut f, 1_000.0 / 48_000.0);
    assert!((0.9..1.05).contains(&pass), "usb rms {pass}");
    let mut f = channel_filter(&ssb).unwrap();
    let reject = filter_rms(&mut f, -1_000.0 / 48_000.0);
    assert!(reject < 0.01, "lsb leak rms {reject}");
}

#[test]
fn channel_filter_rejects_out_of_range_bandwidth() {
    for params in [
        ChannelParams::new(
            "nfm",
            &NfmParams {
                bandwidth_hz: f64::NAN,
                ..NfmParams::default()
            },
        )
        .expect("nfm settings"),
        ChannelParams::new(
            "am",
            &AmParams {
                bandwidth_hz: 0.0,
                ..AmParams::default()
            },
        )
        .expect("am settings"),
        ChannelParams::new(
            "ssb",
            &SsbParams {
                sideband: Sideband::Usb,
                bandwidth_hz: 50.0,
            },
        )
        .expect("ssb settings"),
    ] {
        assert!(
            matches!(
                channel_filter(&params),
                Err(ChannelError::InvalidSettings(_))
            ),
            "{} must be rejected",
            params.type_id()
        );
    }
}

fn tone(hz: f64, rate: f64, len: usize) -> Vec<Complex<f32>> {
    (0..len)
        .map(|n| Complex::from_polar(1.0, (TAU * (hz * n as f64 / rate).fract()) as f32))
        .collect()
}

fn level_db(front: &mut ChannelFront, iq: &[Complex<f32>]) -> f64 {
    let mut out = Vec::new();
    let mut all = Vec::new();
    for block in iq.chunks(4_096) {
        front.process(block, &mut out);
        all.extend_from_slice(&out);
    }
    let settled = &all[all.len() / 2..];
    let power = settled.iter().map(|s| f64::from(s.norm_sqr())).sum::<f64>();
    10.0 * (power / settled.len() as f64).log10()
}

#[test]
fn a_decimating_filter_takes_the_last_halving_and_still_stops_what_folds_back() {
    let params = ChannelParams::of(&WfmParams::default()).expect("wfm settings");
    let rate = 1_920_000.0;
    let mut front = ChannelFront::new(&params, rate, 0.0).expect("front");
    assert_eq!(front.filter.decimation(), 2);
    assert_eq!(front.wide_rate, 480_000.0);
    let len = 960_000;
    let mut out = Vec::new();
    front.process(&tone(0.0, rate, len), &mut out);
    assert!(
        (out.len() as f64 - len as f64 / 8.0).abs() <= 2.0,
        "{} out",
        out.len()
    );
    for (hz, passes) in [
        (20_000.0, true),
        (-85_000.0, true),
        (130_000.0, false),
        (-200_000.0, false),
        (250_000.0, false),
        (455_000.0, false),
    ] {
        let mut front = ChannelFront::new(&params, rate, 0.0).expect("front");
        let db = level_db(&mut front, &tone(hz, rate, len));
        if passes {
            assert!(db.abs() < 0.05, "{hz} Hz passes at {db} dB");
        } else {
            assert!(db < -99.0, "{hz} Hz leaks at {db} dB");
        }
    }
}

#[test]
fn a_filter_at_the_decoders_rate_leaves_the_converter_whole() {
    let params = ChannelParams::of(&NfmParams::default()).expect("nfm settings");
    let front = ChannelFront::new(&params, 1_920_000.0, 0.0).expect("front");
    assert_eq!(front.filter.decimation(), 1);
    assert_eq!(front.wide_rate, input_rate(&params));
}

#[test]
fn only_the_modes_with_an_encoder_transmit() {
    let types: Vec<String> = sdrmm_decoder::encoder::encoders()
        .into_iter()
        .map(|d| d.type_id)
        .collect();
    assert_eq!(
        types,
        [
            "nfm",
            "am",
            "wfm",
            "ssb",
            "dmr",
            "dmr_data",
            "aprs",
            "rtty",
            "psk",
            "morse",
            "ft8",
            "ft4",
            "ism",
            "waveform",
            "mimo_link"
        ]
    );
}

#[test]
fn every_built_in_opens_on_its_own_defaults() {
    for encoder in encoders() {
        let descriptor = encoder.descriptor();
        let params = EncoderParams {
            type_id: descriptor.type_id.clone(),
            settings: descriptor.defaults.clone(),
        };
        assert!(encoder.open(&params).is_ok(), "{}", descriptor.type_id);
        assert!(descriptor.rate_hz > 0.0 && descriptor.bandwidth_hz > 0.0);
        assert_eq!(
            descriptor.input == EncoderInput::Message,
            !descriptor.message.is_empty(),
            "{}",
            descriptor.type_id
        );
    }
}

#[test]
fn every_encoder_takes_its_whole_form_and_nothing_past_it() {
    for encoder in encoders() {
        let descriptor = encoder.descriptor();
        let form = &descriptor.settings;
        let with = |field: &sdrmm_wire::SettingField, value: serde_json::Value| {
            let mut settings = descriptor.defaults.clone();
            commit(form, &mut settings, field, value);
            EncoderParams {
                type_id: descriptor.type_id.clone(),
                settings,
            }
        };
        for field in form {
            let Corners { taken, refused } = corners(&field.control);
            for value in taken {
                let params = with(field, value);
                assert!(
                    encoder.open(&params).is_ok() && encoder.width_hz(&params).is_ok(),
                    "{} refuses {}",
                    descriptor.type_id,
                    params.settings
                );
            }
            for value in refused {
                let params = with(field, value);
                assert!(
                    matches!(
                        encoder.open(&params).map(drop),
                        Err(EncoderError::Settings { .. })
                    ) && matches!(
                        encoder.width_hz(&params),
                        Err(EncoderError::Settings { .. })
                    ),
                    "{} takes {}",
                    descriptor.type_id,
                    params.settings
                );
            }
        }
    }
}

#[test]
fn an_encoder_refuses_another_encoders_settings_and_an_audio_one_composes_nothing() {
    let nfm = encoder("nfm").expect("nfm encodes");
    assert!(matches!(
        nfm.open(&EncoderParams::bare("am")),
        Err(EncoderError::WrongType { got, .. }) if got == "am"
    ));
    assert!(matches!(
        nfm.compose(&serde_json::json!({})),
        Err(EncoderError::NoMessages(id)) if id == "nfm"
    ));
    assert_eq!(encoder("aprs").expect("aprs").descriptor().message.len(), 4);
    assert!(matches!(
        encoder("adsb"),
        Err(EncoderError::Unknown(id)) if id == "adsb"
    ));
}

fn offered_widths(field: &sdrmm_wire::SettingField) -> Vec<serde_json::Value> {
    match &field.control {
        sdrmm_wire::Control::Choice { options } if field.key == "bandwidth_hz" => {
            options.iter().map(|option| option.value.clone()).collect()
        }
        _ => Vec::new(),
    }
}

fn with_width(field: &sdrmm_wire::SettingField, width: serde_json::Value) -> serde_json::Value {
    let mut settings = serde_json::Map::new();
    for condition in &field.when {
        if let Some(value) = condition.any_of.first() {
            settings.insert(condition.key.clone(), value.clone());
        }
    }
    settings.insert(field.key.clone(), width);
    serde_json::Value::Object(settings)
}

#[test]
fn every_offered_bandwidth_builds_a_channel_filter() {
    for decoder in decoders() {
        let descriptor = decoder.descriptor();
        for field in &descriptor.settings {
            for width in offered_widths(field) {
                let params = ChannelParams::holding(
                    descriptor.type_id.clone(),
                    with_width(field, width.clone()),
                );
                assert!(
                    decoder.filter(&params).is_ok() && decoder.normalize(&params).is_ok(),
                    "{} offers {width} Hz but refuses it",
                    descriptor.type_id
                );
            }
        }
    }
}

#[test]
fn every_mode_lands_on_the_detector_that_made_its_audio() {
    use crate::{DmrParams, NfmParams, SsbParams, WfmParams};
    use sdrmm_decoder::{ClickProfile, click_profile};
    for (params, profile) in [
        (
            ChannelParams::new("nfm", &NfmParams::default()).expect("nfm settings"),
            ClickProfile::Discriminator,
        ),
        (
            ChannelParams::new("wfm", &WfmParams::default()).expect("wfm settings"),
            ClickProfile::Discriminator,
        ),
        (
            ChannelParams::new("ssb", &SsbParams::default()).expect("ssb settings"),
            ClickProfile::Detector,
        ),
        (
            ChannelParams::new("dmr", &DmrParams::default()).expect("dmr settings"),
            ClickProfile::Vocoder,
        ),
    ] {
        assert_eq!(click_profile(&params), profile, "{params:?}");
    }
}

#[test]
fn every_decoder_that_keeps_its_state_over_a_retune_says_why() {
    for decoder in super::decoders() {
        if let sdrmm_decoder::Retune::Keeps(reason) = decoder.retune() {
            assert!(
                !reason.trim().is_empty(),
                "{} keeps its state over a retune without saying why",
                decoder.descriptor().type_id
            );
        }
    }
}

#[test]
fn every_positive_fixture_states_what_it_must_read() {
    for (type_id, positive) in super::positives() {
        assert!(
            positive.proves_a_decode(),
            "{type_id} has no expected payload, so its fixture proves nothing"
        );
    }
}

const CORNER_BLOCK: usize = 4_096;

/// What one form field must take and must refuse: each end of a number's range and one step
/// past it, every option of a choice and one it does not list.
#[derive(Default)]
struct Corners {
    taken: Vec<serde_json::Value>,
    refused: Vec<serde_json::Value>,
}

fn corners(control: &sdrmm_wire::Control) -> Corners {
    use sdrmm_wire::Control;
    match control {
        Control::Number(spec) => number_corners(spec),
        Control::Live { fallback } if matches!(fallback.as_ref(), Control::Number(_)) => {
            corners(fallback)
        }
        Control::Choice { options } => Corners {
            taken: options.iter().map(|option| option.value.clone()).collect(),
            refused: unlisted(options).into_iter().collect(),
        },
        _ => Corners::default(),
    }
}

fn number_corners(spec: &sdrmm_wire::NumberSpec) -> Corners {
    let step = spec.step.unwrap_or(1.0);
    let mut corners = Corners::default();
    for (bound, past) in [(spec.min, -step), (spec.max, step)] {
        if let Some(bound) = bound {
            corners.taken.push(number(bound));
            corners.refused.push(number(bound + past));
        }
    }
    corners
}

fn number(value: f64) -> serde_json::Value {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        serde_json::Value::from(value as i64)
    } else {
        serde_json::Value::from(value)
    }
}

fn unlisted(options: &[sdrmm_wire::ParamOption]) -> Option<serde_json::Value> {
    let values = || options.iter().map(|option| &option.value);
    if values().any(serde_json::Value::is_string) {
        return Some(serde_json::Value::from("unlisted"));
    }
    let highest = values()
        .filter_map(serde_json::Value::as_f64)
        .fold(None, |high: Option<f64>, value| {
            Some(high.map_or(value, |high| high.max(value)))
        })?;
    Some(number(highest + 1.0))
}

fn set_at(settings: &mut serde_json::Value, key: &str, value: serde_json::Value) {
    let mut node = settings;
    let mut parts = key.split('.').peekable();
    while let Some(part) = parts.next() {
        if !node.is_object() {
            *node = serde_json::Value::Object(serde_json::Map::new());
        }
        let serde_json::Value::Object(map) = node else {
            return;
        };
        if parts.peek().is_none() {
            map.insert(part.to_owned(), value);
            return;
        }
        node = map
            .entry(part.to_owned())
            .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    }
}

fn same_value(a: &serde_json::Value, b: &serde_json::Value) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(a), Some(b)) => a == b,
        _ => a == b,
    }
}

fn shown(field: &sdrmm_wire::SettingField, settings: &serde_json::Value) -> bool {
    field.when.iter().all(|condition| {
        let held =
            sdrmm_wire::channel::lookup(settings, &condition.key).filter(|value| !value.is_null());
        match held {
            Some(held) if condition.any_of.is_empty() => !held.is_null(),
            Some(held) => condition.any_of.iter().any(|any| same_value(any, held)),
            None => false,
        }
    })
}

/// A value the field at `key` takes, for a field shown while that one is set at all.
fn any_value(form: &[sdrmm_wire::SettingField], key: &str) -> Option<serde_json::Value> {
    let field = form.iter().find(|field| field.key == key)?;
    field.fallback.clone().or_else(|| {
        corners(&field.control)
            .taken
            .into_iter()
            .find(|value| !value.is_null())
    })
}

/// `key` set to `value` as the face commits it: the fields it brings into view take their
/// fallbacks, a ceiling it sits under rises to it, and fields kept under it come down to it.
fn commit(
    form: &[sdrmm_wire::SettingField],
    settings: &mut serde_json::Value,
    field: &sdrmm_wire::SettingField,
    value: serde_json::Value,
) {
    for condition in &field.when {
        if let Some(shown) = condition
            .any_of
            .first()
            .cloned()
            .or_else(|| any_value(form, &condition.key))
        {
            set_at(settings, &condition.key, shown);
        }
    }
    if let Some(ceiling) = &field.at_most {
        let held =
            sdrmm_wire::channel::lookup(settings, ceiling).and_then(serde_json::Value::as_f64);
        if held
            .zip(value.as_f64())
            .is_some_and(|(held, wanted)| held < wanted)
        {
            set_at(settings, ceiling, value.clone());
        }
    }
    for kept in form
        .iter()
        .filter(|kept| kept.at_most.as_ref() == Some(&field.key))
    {
        let held =
            sdrmm_wire::channel::lookup(settings, &kept.key).and_then(serde_json::Value::as_f64);
        if held
            .zip(value.as_f64())
            .is_some_and(|(held, limit)| held > limit)
        {
            set_at(settings, &kept.key, value.clone());
        }
    }
    set_at(settings, &field.key, value);
    for unset in form {
        let missing = sdrmm_wire::channel::lookup(settings, &unset.key)
            .is_none_or(serde_json::Value::is_null);
        if let Some(fallback) = unset.fallback.as_ref().filter(|_| missing)
            && shown(unset, settings)
        {
            set_at(settings, &unset.key, fallback.clone());
        }
    }
}

/// The defaults with `field` committed at `value`.
fn cornered(
    form: &[sdrmm_wire::SettingField],
    defaults: &ChannelSettings,
    field: &sdrmm_wire::SettingField,
    value: serde_json::Value,
) -> ChannelSettings {
    let mut settings = defaults.clone();
    commit(form, &mut settings.params.settings, field, value);
    settings
}

/// Opens `settings` and runs a block of noise and one of NaN through it; what went wrong, if
/// anything did.
fn open_and_run(
    decoder: &dyn sdrmm_decoder::Decoder,
    settings: &ChannelSettings,
) -> Option<String> {
    use sdrmm_decoder::ChannelOutputs;
    let input_rate = match decoder.layout(&settings.params) {
        Ok(layout) => layout.input_rate_hz,
        Err(error) => return Some(format!("refused: {error}")),
    };
    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut channel = decoder.open(ChannelCtx::at(input_rate), settings)?;
        let mut out = ChannelOutputs::default();
        let noise = sdrmm_decoder_test_support::complex_noise(0xc0de, 0.5, CORNER_BLOCK);
        channel.process(&noise, &mut out);
        out.reset();
        channel.process(
            &vec![Complex::new(f32::NAN, f32::NAN); CORNER_BLOCK],
            &mut out,
        );
        Ok::<(), ChannelError>(())
    }));
    match run {
        Ok(Ok(())) => None,
        Ok(Err(error)) => Some(format!("refused: {error}")),
        Err(_) => Some("panicked".to_owned()),
    }
}

/// What went wrong taking `value` into `field` with every other setting at its default, if
/// anything: the face reaches that state in one step, so the decoder has to take it.
fn take_fault(
    decoder: &dyn sdrmm_decoder::Decoder,
    defaults: &ChannelSettings,
    field: &sdrmm_wire::SettingField,
    value: &serde_json::Value,
) -> Option<String> {
    let form = &decoder.descriptor().settings;
    open_and_run(decoder, &cornered(form, defaults, field, value.clone()))
}

/// Whether opening `settings` at the rate the decoder's defaults run at is refused for them.
fn refuses(
    decoder: &dyn sdrmm_decoder::Decoder,
    defaults: &ChannelSettings,
    settings: &ChannelSettings,
) -> bool {
    let input_rate = decoder
        .layout(&defaults.params)
        .map_or(0.0, |layout| layout.input_rate_hz);
    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        decoder.open(ChannelCtx::at(input_rate), settings).map(drop)
    }));
    matches!(run, Ok(Err(ChannelError::InvalidSettings(_))))
}

fn corner_faults(decoder: &dyn sdrmm_decoder::Decoder) -> Vec<String> {
    let descriptor = decoder.descriptor();
    let defaults = home_settings(&descriptor.type_id);
    let form = &descriptor.settings;
    let mut faults: Vec<String> = open_and_run(decoder, &defaults)
        .map(|fault| format!("{} defaults: {fault}", descriptor.type_id))
        .into_iter()
        .collect();
    for field in form {
        let Corners { taken, refused } = corners(&field.control);
        for value in taken {
            if let Some(fault) = take_fault(decoder, &defaults, field, &value) {
                faults.push(format!(
                    "{} {} = {value}: {fault}",
                    descriptor.type_id, field.key
                ));
            }
        }
        for value in refused {
            if !refuses(
                decoder,
                &defaults,
                &cornered(form, &defaults, field, value.clone()),
            ) {
                faults.push(format!(
                    "{} {} = {value}: off the form yet not refused",
                    descriptor.type_id, field.key
                ));
            }
        }
    }
    faults
}

#[test]
fn every_decoder_takes_its_whole_form_and_nothing_past_it() {
    let faults: Vec<String> = decoders()
        .iter()
        .flat_map(|decoder| corner_faults(decoder.as_ref()))
        .collect();
    assert!(
        faults.is_empty(),
        "{} faults:\n{}",
        faults.len(),
        faults.join("\n")
    );
}

/// Why the settings a decoder shapes `settings` into do not hold still, if they do not. A host
/// stores them and hands them back, so they have to pass the form and shape to themselves.
fn shape_fault(decoder: &dyn sdrmm_decoder::Decoder, settings: &ChannelSettings) -> Option<String> {
    let shaped = match decoder.normalize(&settings.params) {
        Ok(shaped) => shaped,
        Err(error) => return Some(format!("refused: {error}")),
    };
    match decoder.normalize(&shaped) {
        Ok(again) if again == shaped => None,
        Ok(again) => Some(format!(
            "{} shapes on to {}",
            shaped.settings, again.settings
        )),
        Err(error) => Some(format!("{} is refused: {error}", shaped.settings)),
    }
}

fn shape_faults(decoder: &dyn sdrmm_decoder::Decoder) -> Vec<String> {
    let descriptor = decoder.descriptor();
    let defaults = home_settings(&descriptor.type_id);
    let form = &descriptor.settings;
    let mut faults = Vec::new();
    let fresh = descriptor.defaults.as_ref().map(|held| &held.params);
    match decoder.normalize(&defaults.params) {
        Ok(shaped) if Some(&shaped) == fresh => {}
        shaped => faults.push(format!(
            "{} opens on {fresh:?} and shapes it to {shaped:?}",
            descriptor.type_id
        )),
    }
    for field in form {
        for value in corners(&field.control).taken {
            let settings = cornered(form, &defaults, field, value.clone());
            if let Some(fault) = shape_fault(decoder, &settings) {
                faults.push(format!(
                    "{} {} = {value}: {fault}",
                    descriptor.type_id, field.key
                ));
            }
        }
    }
    faults
}

#[test]
fn every_shaped_setting_stays_on_the_form_and_shapes_to_itself() {
    let faults: Vec<String> = decoders()
        .iter()
        .flat_map(|decoder| shape_faults(decoder.as_ref()))
        .collect();
    assert!(
        faults.is_empty(),
        "{} faults:\n{}",
        faults.len(),
        faults.join("\n")
    );
}

/// What a face showing `shown` sends once `field` is set to `value` on it.
fn faced(
    form: &[sdrmm_wire::SettingField],
    shown: &ChannelParams,
    field: &sdrmm_wire::SettingField,
    value: serde_json::Value,
) -> ChannelParams {
    let mut settings = shown.settings.clone();
    commit(form, &mut settings, field, value);
    ChannelParams::holding(shown.type_id(), settings)
}

/// What a face showing `shown` sends to take back an edit that turned `was` into `edited`.
fn taken_back(shown: &ChannelParams, was: &ChannelParams, edited: &ChannelParams) -> ChannelParams {
    let mut settings = shown.settings.clone();
    let keys = [&was.settings, &edited.settings]
        .into_iter()
        .filter_map(serde_json::Value::as_object)
        .flat_map(serde_json::Map::keys);
    for key in keys {
        let before = was.settings.get(key);
        if before == edited.settings.get(key) {
            continue;
        }
        settings[key.as_str()] = before.cloned().unwrap_or_default();
    }
    ChannelParams::holding(shown.type_id(), settings)
}

/// Why one edit of `field` on a channel holding `start` does not survive a save and a reload,
/// or does not give `start` back once taken back, if either.
fn round_trip_fault(
    decoder: &dyn sdrmm_decoder::Decoder,
    start: &ChannelParams,
    field: &sdrmm_wire::SettingField,
    value: &serde_json::Value,
) -> Option<String> {
    let form = &decoder.descriptor().settings;
    let edited = faced(form, start, field, value.clone());
    let moved = sdrmm_decoder::reshape(decoder, Some(start), &edited).ok()?;
    let saved = serde_json::to_string(&moved).expect("params serialize");
    let loaded: ChannelParams = serde_json::from_str(&saved).expect("params parse");
    match sdrmm_decoder::reshape(decoder, None, &loaded) {
        Ok(opened) if opened == moved => {}
        opened => return Some(format!("{saved} reloads as {opened:?}")),
    }
    let undone = taken_back(&moved, start, &edited);
    match sdrmm_decoder::reshape(decoder, Some(&moved), &undone) {
        Ok(back) if back.settings == start.settings => None,
        Ok(back) => Some(format!(
            "shows {} and comes back as {}",
            moved.settings, back.settings
        )),
        Err(error) => Some(format!("is refused on the way back: {error}")),
    }
}

/// Every corner of the form as one edit, from every corner the decoder takes as asked.
fn round_trip_faults(decoder: &dyn sdrmm_decoder::Decoder) -> Vec<String> {
    let descriptor = decoder.descriptor();
    let defaults = home_settings(&descriptor.type_id);
    let form = &descriptor.settings;
    let edits: Vec<(&sdrmm_wire::SettingField, serde_json::Value)> = form
        .iter()
        .flat_map(|field| {
            let taken = corners(&field.control).taken;
            taken.into_iter().map(move |value| (field, value))
        })
        .collect();
    let mut faults = Vec::new();
    for (corner, at) in &edits {
        let asked = cornered(form, &defaults, corner, at.clone()).params;
        let Ok(start) = sdrmm_decoder::reshape(decoder, None, &asked) else {
            continue;
        };
        if start.asked.is_some() {
            continue;
        }
        for (field, value) in &edits {
            if let Some(fault) = round_trip_fault(decoder, &start, field, value) {
                faults.push(format!(
                    "{} on {}, {} = {value}: {fault}",
                    descriptor.type_id, start.settings, field.key
                ));
            }
        }
    }
    faults
}

#[test]
fn every_shaped_setting_survives_a_reload_and_comes_back_once_its_cause_is_undone() {
    let faults: Vec<String> = decoders()
        .iter()
        .flat_map(|decoder| round_trip_faults(decoder.as_ref()))
        .collect();
    assert!(
        faults.is_empty(),
        "{} faults:\n{}",
        faults.len(),
        faults.join("\n")
    );
}

#[test]
fn a_decoder_shapes_a_setting_some_edit_of_its_form_brings_back() {
    let shaped = decoders().iter().any(|decoder| {
        let descriptor = decoder.descriptor();
        let defaults = home_settings(&descriptor.type_id).params;
        let start = sdrmm_decoder::reshape(decoder.as_ref(), None, &defaults).expect("defaults");
        descriptor.settings.iter().any(|field| {
            corners(&field.control).taken.into_iter().any(|value| {
                let edited = faced(&descriptor.settings, &start, field, value);
                sdrmm_decoder::reshape(decoder.as_ref(), Some(&start), &edited)
                    .is_ok_and(|moved| moved.asked.is_some())
            })
        })
    });
    assert!(
        shaped,
        "no edit of any form is shaped, so the round trip checks nothing"
    );
}

fn heard(signature: &sdrmm_wire::SignalSignature, bandwidth_hz: f64) -> sdrmm_wire::IdentSignal {
    sdrmm_wire::IdentSignal {
        modulation: signature.modulations.first().copied().unwrap_or_default(),
        bandwidth_hz,
        symbol_rate_hz: signature
            .symbol_rate_hz
            .map(|rate| f64::midpoint(rate.low, rate.high)),
        ..sdrmm_wire::IdentSignal::default()
    }
}

#[test]
fn every_tuned_setting_stays_on_the_form() {
    for decoder in decoders() {
        let descriptor = decoder.descriptor();
        let defaults = home_settings(&descriptor.type_id).params;
        for signature in &descriptor.signatures {
            let widths = signature.bandwidth_hz;
            for bandwidth_hz in [
                widths.low,
                f64::midpoint(widths.low, widths.high),
                widths.high,
            ] {
                let tuned = decoder.tune(&defaults, &heard(signature, bandwidth_hz));
                assert!(
                    tuned.is_ok(),
                    "{} tuned to {} at {bandwidth_hz} Hz: {:?}",
                    descriptor.type_id,
                    signature.name,
                    tuned.err()
                );
            }
        }
    }
}
