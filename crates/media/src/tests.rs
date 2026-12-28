use std::{thread, time::Duration};

use sdrmm_codec::aac::{AudioConfig as DrmAudio, AudioMode, Coding as DrmCoding, hdc};

use super::*;

fn decode(codec: &Codec, data: &[u8], chunk: usize) -> Vec<(Option<i64>, Payload)> {
    let mut decoder = decoder::Decoder::new(codec).expect("decoder");
    let mut out = Vec::new();
    for block in data.chunks(chunk) {
        decoder.push(block, None, &mut out).expect("decode");
    }
    decoder.finish(&mut out).expect("flush");
    out
}

#[test]
fn dvb_aac_and_dolby_produce_stereo_pcm_across_pes_boundaries() {
    for (kind, data) in [
        (
            Codec::Aac,
            include_bytes!("../../../fixtures/broadcast_audio/tone.aac").as_slice(),
        ),
        (
            Codec::Ac3,
            include_bytes!("../../../fixtures/broadcast_audio/tone.ac3").as_slice(),
        ),
        (
            Codec::Eac3,
            include_bytes!("../../../fixtures/broadcast_audio/tone.eac3").as_slice(),
        ),
    ] {
        let reference = decode(&kind, data, data.len());
        let fragmented = decode(&kind, data, 73);
        assert_eq!(reference.len(), fragmented.len());
        let mut energy = [0.0_f64; 2];
        let mut samples = 0;
        for ((_, a), (_, b)) in reference.iter().zip(&fragmented) {
            let (Payload::Audio(a), Payload::Audio(b)) = (a, b) else {
                panic!("audio");
            };
            assert_eq!(a, b);
            for pair in a.as_chunks::<2>().0 {
                energy[0] += f64::from(pair[0]).powi(2);
                energy[1] += f64::from(pair[1]).powi(2);
                samples += 1;
            }
        }
        assert!((18000..24000).contains(&samples), "{kind:?}: {samples}");
        assert!(
            energy[0] > 100.0 && energy[1] > 20.0,
            "{kind:?}: {energy:?}"
        );
        assert!(energy[0] > energy[1] * 3.0 && energy[0] < energy[1] * 5.0);
    }
}

#[test]
fn dvb_mp2_decodes_in_pure_rust_across_pes_boundaries() {
    let data = include_bytes!("../../../fixtures/broadcast_audio/tone_48k_mono.mp2");
    let pcm = |chunk: usize| -> Vec<Vec<f32>> {
        decode(&Codec::Mp2, data, chunk)
            .into_iter()
            .map(|(_, payload)| match payload {
                Payload::Audio(pcm) => pcm,
                _ => panic!("audio"),
            })
            .collect()
    };
    let reference = pcm(data.len());
    assert_eq!(reference, pcm(73));
    assert_eq!(reference.len(), 20);
    assert!(reference.iter().all(|frame| frame.len() == 2 * 1152));
}

#[test]
fn mp2_frames_carry_their_pes_time_onwards() {
    let data = include_bytes!("../../../fixtures/broadcast_audio/tone_48k_mono.mp2");
    let mut decoder = decoder::Decoder::new(&Codec::Mp2).expect("decoder");
    let mut out = Vec::new();
    decoder
        .push(&data[..300], Some(9_000), &mut out)
        .expect("decode");
    decoder
        .push(&data[300..576], Some(50_000), &mut out)
        .expect("decode");
    let times: Vec<_> = out.iter().map(|(pts, _)| *pts).collect();
    assert_eq!(times, [Some(9_000), Some(11_160), Some(50_000)]);
}

#[test]
fn mpeg2_h264_and_hevc_decode_reordered_color_pictures_across_pes_boundaries() {
    for (kind, data) in [
        (
            Codec::Mpeg2,
            include_bytes!("../../../fixtures/broadcast_audio/pattern.m2v").as_slice(),
        ),
        (
            Codec::H264,
            include_bytes!("../../../fixtures/broadcast_audio/pattern.h264").as_slice(),
        ),
        (
            Codec::H265,
            include_bytes!("../../../fixtures/broadcast_audio/pattern.hevc").as_slice(),
        ),
    ] {
        let reference = decode(&kind, data, data.len());
        let fragmented = decode(&kind, data, 173);
        assert_eq!(
            reference.len(),
            if kind == Codec::Mpeg2 { 12 } else { 10 },
            "{kind:?}"
        );
        assert_eq!(reference.len(), fragmented.len());
        for ((_, a), (_, b)) in reference.iter().zip(&fragmented) {
            let (Payload::Video(a), Payload::Video(b)) = (a, b) else {
                panic!("video");
            };
            assert_eq!(a, b);
            assert_eq!((a.width, a.height), (160, 96));
            assert_eq!(a.rgb.len(), 160 * 96 * 3);
            assert!(a.rgb.iter().any(|&v| v > 200));
            assert!(a.rgb.iter().any(|&v| v < 20));
        }
    }
}

const PATTERNS: [(Codec, &[u8]); 3] = [
    (
        Codec::Mpeg2,
        include_bytes!("../../../fixtures/broadcast_audio/pattern.m2v"),
    ),
    (
        Codec::H264,
        include_bytes!("../../../fixtures/broadcast_audio/pattern.h264"),
    ),
    (
        Codec::H265,
        include_bytes!("../../../fixtures/broadcast_audio/pattern.hevc"),
    ),
];

fn pictures(out: Vec<(Option<i64>, Payload)>) -> (Vec<VideoPicture>, usize) {
    let mut unseen = 0;
    let shown = out
        .into_iter()
        .filter_map(|(_, payload)| match payload {
            Payload::Video(picture) => Some(picture),
            Payload::Unseen => {
                unseen += 1;
                None
            }
            _ => panic!("video"),
        })
        .collect();
    (shown, unseen)
}

#[test]
fn a_viewer_who_joins_sees_only_whole_pictures_from_the_next_keyframe_on() {
    for (kind, pattern) in PATTERNS {
        let data = pattern.repeat(3);
        let (reference, _) = pictures(decode(&kind, &data, 173));
        let mut decoder = decoder::Decoder::new(&kind).expect("decoder");
        let mut out = Vec::new();
        for (at, block) in data.chunks(173).enumerate() {
            decoder.watch(at * 173 > data.len() / 2);
            decoder.push(block, None, &mut out).expect("decode");
        }
        decoder.finish(&mut out).expect("flush");
        let (shown, unseen) = pictures(out);
        assert!(shown.len() >= 9, "{kind:?}: {}", shown.len());
        assert!(
            shown == reference[reference.len() - shown.len()..],
            "{kind:?}"
        );
        assert!(
            (shown.len() + unseen).abs_diff(reference.len()) <= 2,
            "{kind:?}: {} shown, {unseen} unseen of {}",
            shown.len(),
            reference.len()
        );
    }
}

#[test]
fn an_unwatched_stream_counts_its_pictures_and_draws_none() {
    let mut media = Media::new().expect("worker");
    let mut out = ChannelOutputs::default();
    out.set_video_wanted(false);
    media.drain(&mut out);
    let (codec, pattern) = PATTERNS[1];
    media.push(&codec, &pattern.repeat(2), None);
    for _ in 0..2000 {
        media.drain(&mut out);
        if media.video_frames >= 19 {
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }
    assert!(media.video_frames >= 19, "{}", media.video_frames);
    assert!(out.video().is_empty());
    assert_eq!(media.video_errors, 0);
}

#[test]
fn a_picture_a_viewer_let_go_of_is_drawn_into_again() {
    let (codec, pattern) = PATTERNS[1];
    let mut decoder = decoder::Decoder::new(&codec).expect("decoder");
    let spare = Vec::with_capacity(160 * 96 * 3);
    let address = spare.as_ptr();
    decoder.lend(spare);
    let mut out = Vec::new();
    decoder.push(pattern, None, &mut out).expect("decode");
    decoder.finish(&mut out).expect("flush");
    let (shown, _) = pictures(out);
    assert_eq!(shown[0].rgb.as_ptr(), address);
}

#[test]
fn resetting_a_fragmented_parser_recovers_at_the_next_complete_stream() {
    let bytes = include_bytes!("../../../fixtures/broadcast_audio/tone.aac");
    let mut decoder = decoder::Decoder::new(&Codec::Aac).expect("decoder");
    let mut output = Vec::new();
    decoder
        .push(&bytes[..17], Some(0), &mut output)
        .expect("partial header");
    decoder.recover().expect("reset parser");
    decoder
        .push(bytes, Some(90000), &mut output)
        .expect("complete stream");
    decoder.finish(&mut output).expect("flush");
    let reference = decode(&Codec::Aac, bytes, bytes.len());
    assert_eq!(output.len(), reference.len());
    for ((_, actual), (_, expected)) in output.iter().zip(&reference) {
        let (Payload::Audio(actual), Payload::Audio(expected)) = (actual, expected) else {
            panic!("audio")
        };
        assert_eq!(actual, expected);
    }
}

fn drm_config(sbr: bool, rate_hz: u32) -> DrmAudio {
    DrmAudio {
        coding: DrmCoding::Aac,
        sbr,
        mode: sdrmm_codec::aac::AudioMode::Mono,
        rate_hz,
        rate_code: 0,
        text: false,
        surround: 0,
        config: [0; sdrmm_codec::aac::MAX_CONFIG],
        config_length: 0,
    }
}

fn drm_pcm(frames: &[u8], config: &DrmAudio) -> Vec<f32> {
    let codec = Codec::fdk(
        &sdrmm_codec::aac::aac_specific_config(config).expect("config"),
        None,
    )
    .expect("codec");
    let raw: Vec<Vec<u8>> = length_prefixed(frames)
        .into_iter()
        .map(|frame| sdrmm_codec::aac::raw_frame(frame, config).expect("frame"))
        .collect();
    decode_audio(&codec, raw.iter().map(Vec::as_slice))
        .expect("decode")
        .concat()
}

#[test]
fn drm_aac_frames_match_the_reference_decoder() {
    let pcm = drm_pcm(
        include_bytes!("../../../fixtures/drm/drm_lc_mono_48k.drm"),
        &drm_config(false, 48_000),
    );
    let reference: Vec<f32> = include_bytes!("../../../fixtures/drm/drm_lc_mono_48k.pcm")
        .as_chunks::<4>()
        .0
        .iter()
        .map(|bytes| f32::from_le_bytes(*bytes))
        .collect();
    assert!(pcm.len().abs_diff(reference.len()) < 100);
    let best = (-128_i32..=128)
        .map(|lag| {
            let mut error = 0.0;
            let mut power = 0.0;
            for i in 12_000..pcm.len().min(reference.len()) - 4096 {
                let actual = pcm[(i as i32 + 2 * lag) as usize];
                let target = reference[i] * std::f32::consts::FRAC_1_SQRT_2;
                error += f64::from(actual - target).powi(2);
                power += f64::from(target).powi(2);
            }
            error / power
        })
        .fold(f64::MAX, f64::min);
    assert!(best < 0.001, "relative error {best}");
}

#[test]
fn drm_he_aac_frames_carry_their_tone() {
    let pcm = drm_pcm(
        include_bytes!("../../../fixtures/drm/drm_he_mono_24k.drm"),
        &drm_config(true, 12_000),
    );
    assert!(
        pcm.len().abs_diff(30 * 1920 * 2 * 2) < 4096,
        "{}",
        pcm.len()
    );
    let left: Vec<f32> = pcm.iter().step_by(2).copied().collect();
    let (frequency, ratio) =
        sdrmm_modem_test_support::audio::dominant_tone(&left[24_000..], f64::from(AUDIO_RATE));
    assert!((frequency - 700.0).abs() < 5.0, "{frequency} Hz");
    assert!(ratio > 10.0, "{ratio}");
}

#[test]
fn xhe_aac_with_four_to_one_sbr_and_pvc_matches_the_reference_decoder() {
    let codec = Codec::fdk(
        include_bytes!("../../../fixtures/drm/xhe_4to1_pvc_38k.asc"),
        Some("xHE-AAC"),
    )
    .expect("codec");
    let mut decoder = decoder::Decoder::new(&codec).expect("decoder");
    let mut out = Vec::new();
    for unit in length_prefixed(include_bytes!("../../../fixtures/drm/xhe_4to1_pvc_38k.aus")) {
        decoder.push(unit, None, &mut out).expect("decode");
    }
    decoder.finish(&mut out).expect("flush");
    let left: Vec<f32> = out
        .into_iter()
        .flat_map(|(_, payload)| match payload {
            Payload::Audio(pcm) => pcm,
            _ => panic!("audio"),
        })
        .step_by(2)
        .collect();
    let reference: Vec<f32> = include_bytes!("../../../fixtures/drm/xhe_4to1_pvc_38k_48k.pcm")
        .as_chunks::<4>()
        .0
        .iter()
        .map(|bytes| f32::from_le_bytes(*bytes))
        .collect();
    let priming = 10_496 * AUDIO_RATE as usize / 38_400;
    let best = (priming - 64..=priming + 64)
        .map(|lag| {
            let mut error = 0.0;
            let mut power = 0.0;
            for (actual, target) in left[lag..].iter().zip(&reference[..reference.len() - 256]) {
                let target = target * std::f32::consts::FRAC_1_SQRT_2;
                error += f64::from(actual - target).powi(2);
                power += f64::from(target).powi(2);
            }
            error / power
        })
        .fold(f64::MAX, f64::min);
    assert!(best < 0.0001, "relative error {best}");
}

fn played(media: &mut Media, done: impl Fn(&Media) -> bool) -> ChannelOutputs {
    let mut out = ChannelOutputs::default();
    for _ in 0..2000 {
        media.drain(&mut out);
        if done(media) {
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }
    out
}

const DRM_LC_48K: &[u8] = include_bytes!("../../../fixtures/drm/drm_lc_mono_48k.drm");

fn drm_units(config: &DrmAudio, fixture: &[u8]) -> (Codec, Vec<Vec<u8>>) {
    let codec = Codec::fdk(
        &sdrmm_codec::aac::aac_specific_config(config).expect("config"),
        None,
    )
    .expect("codec");
    let units = length_prefixed(fixture)
        .into_iter()
        .map(|frame| sdrmm_codec::aac::raw_frame(frame, config).expect("frame"))
        .collect();
    (codec, units)
}

#[test]
fn a_lost_unit_conceals_its_length_and_keeps_the_audio_around_it() {
    let (codec, units) = drm_units(&drm_config(false, 48_000), DRM_LC_48K);
    let pcm = |gap: bool| {
        let mut media = Media::new().expect("worker");
        for (index, unit) in units[..12].iter().enumerate() {
            if gap && index == 6 {
                media.lose(&codec, 1, "lost");
            }
            media.push(&codec, unit, None);
        }
        let out = played(&mut media, |media| media.audio_frames >= 12);
        assert_eq!(media.audio_frames, 12, "{:?}", media.audio_error);
        assert!(media.input_idle());
        out.audio_pcm
    };
    let plain = pcm(false);
    let gapped = pcm(true);
    assert_eq!(gapped.len(), plain.len() + 960 * 2);
    let energy = |pcm: &[f32]| {
        pcm.iter()
            .map(|s| f64::from(*s) * f64::from(*s))
            .sum::<f64>()
    };
    assert!(energy(&plain) > 0.0);
    assert!((energy(&gapped) - energy(&plain)).abs() < energy(&plain) / 1e6);
}

#[test]
fn a_named_codec_leads_its_errors_with_its_name() {
    let (_, units) = drm_units(&drm_config(false, 48_000), DRM_LC_48K);
    let mut media = Media::new().expect("worker");
    let codec = Codec::fdk(&[0x09, 0x88], Some("xHE-AAC")).expect("codec");
    media.push(&codec, &units[0], None);
    played(&mut media, |media| media.audio_errors > 0);
    let error = media.audio_error.expect("an error");
    assert!(error.starts_with("xHE-AAC: "), "{error}");
}

#[test]
fn a_unit_too_long_for_one_chunk_is_refused_and_counted() {
    let mut media = Media::new().expect("worker");
    let codec = Codec::fdk(&[0x11, 0x88], None).expect("codec");
    media.push(&codec, &[0; CHUNK_BYTES + 1], None);
    assert_eq!(media.audio_errors, 1);
    assert_eq!(
        media.audio_error.as_deref(),
        Some("Broadcast media input overflow")
    );
}

const MP2_TONE: &[u8] = include_bytes!("../../../fixtures/broadcast_audio/tone_48k_mono.mp2");
const MP2_FRAMES: u32 = 20;
const MP2_FRAME_SAMPLES: usize = 1152;

fn resident(media: &Media) -> usize {
    media.resident.load(Ordering::Acquire)
}

#[test]
fn a_clocked_frame_waits_for_its_presentation_time() {
    let mut media = Media::new().expect("worker");
    media.enable_clock();
    media.push(&Codec::Mp2, MP2_TONE, Some(0));
    let held = MP2_FRAMES as usize - 1;
    let out = played(&mut media, |media| media.pending.len() == held);
    assert_eq!(media.pending.len(), held);
    assert_eq!(media.audio_frames, 1);
    assert_eq!(out.audio_pcm.len(), 2 * MP2_FRAME_SAMPLES);
    media.advance(MP2_FRAME_SAMPLES, 48_000.0);
    let out = played(&mut media, |media| media.audio_frames == 2);
    assert_eq!(media.audio_frames, 2);
    assert!((out.audio_pcm.len() / 2).abs_diff(MP2_FRAME_SAMPLES) <= 3);
    assert_eq!(media.pending.len(), held - 1);
    assert!(media.spares.slots() < SPARE_SLOTS);
}

#[test]
fn a_picture_waits_coded_until_its_decode_time_nears() {
    let mut media = Media::new().expect("worker");
    media.enable_clock();
    let mut out = ChannelOutputs::default();
    media.push_at(&Codec::H264, &[0; 64], Some(0), None);
    media.drain(&mut out);
    assert!(media.parked.is_empty());
    media.push_at(&Codec::H264, &[0; 64], Some(93_600), Some(90_000));
    media.drain(&mut out);
    assert_eq!(media.parked.len(), 1);
    media.advance(36_000, 48_000.0);
    media.drain(&mut out);
    assert_eq!(media.parked.len(), 1);
    media.advance(8_000, 48_000.0);
    media.drain(&mut out);
    assert!(media.parked.is_empty());
}

#[test]
fn pictures_beyond_the_hold_are_refused_and_counted() {
    let mut media = Media::new().expect("worker");
    media.enable_clock();
    media.push_at(
        &Codec::H264,
        &vec![0; (PARKED_SLOTS + 1) * CHUNK_BYTES],
        Some(0),
        None,
    );
    assert_eq!(media.video_errors, 1);
    assert!(media.parked.is_empty());
}

#[test]
fn an_overflow_of_held_pictures_starts_the_clock_over() {
    let mut media = Media::new().expect("worker");
    media.enable_clock();
    let mut out = ChannelOutputs::default();
    media.push_at(&Codec::H264, &[0; 64], Some(0), None);
    media.drain(&mut out);
    let late = Some(450_000);
    media.push_at(
        &Codec::H264,
        &vec![0; PARKED_SLOTS * CHUNK_BYTES],
        late,
        None,
    );
    media.drain(&mut out);
    assert_eq!(media.parked.len(), PARKED_SLOTS);
    media.push_at(&Codec::H264, &[0; 64], late, None);
    assert_eq!(media.video_errors, 1);
    media.push_at(&Codec::H264, &[0; 64], late, None);
    media.drain(&mut out);
    assert!(media.parked.is_empty());
}

#[test]
fn a_reset_drops_the_frames_held_and_frees_their_budget() {
    let mut media = Media::new().expect("worker");
    media.enable_clock();
    media.push(&Codec::Mp2, MP2_TONE, Some(0));
    let held = MP2_FRAMES as usize - 1;
    played(&mut media, |media| media.pending.len() == held);
    assert!(resident(&media) > 0);
    media.reset();
    assert!(media.pending.is_empty());
    assert_eq!(resident(&media), 0);
    assert_eq!(media.audio_frames, 0);
    assert!(SPARE_SLOTS - media.spares.slots() >= held);
}

#[test]
fn an_overflow_drops_the_frames_of_the_stream_before_it() {
    let mut media = Media::new().expect("worker");
    media.push(&Codec::Mp2, MP2_TONE, Some(0));
    media.push(
        &Codec::fdk(&[0x11, 0x88], None).expect("codec"),
        &[0; CHUNK_BYTES + 1],
        None,
    );
    assert_eq!(media.audio_errors, 1);
    media.push(&Codec::Mp2, MP2_TONE, Some(0));
    played(&mut media, |media| media.audio_frames >= MP2_FRAMES);
    assert_eq!(media.audio_frames, MP2_FRAMES);
    assert_eq!(resident(&media), 0);
}

#[test]
fn frames_decoded_before_an_overflow_do_not_set_the_clock_after_it() {
    let mut media = Media::new().expect("worker");
    media.enable_clock();
    let tone_ticks = u64::from(MP2_FRAMES) * MP2_FRAME_SAMPLES as u64 * 90 / 48;
    for tone in 0..4 {
        media.push(&Codec::Mp2, MP2_TONE, Some(tone * tone_ticks));
    }
    played(&mut media, |media| {
        media.pending.len() == OUTPUT_SLOTS && media.output.slots() == OUTPUT_SLOTS
    });
    assert_eq!(media.output.slots(), OUTPUT_SLOTS);
    media.overflow(false);
    let before = media.audio_frames;
    media.push(&Codec::Mp2, MP2_TONE, Some(600_000));
    played(&mut media, |media| media.audio_frames > before);
    assert_eq!(media.audio_frames, before + 1);
}

/// A clocked player whose decoded frames the test sends itself.
fn hand_fed() -> (Media, Producer<Output>) {
    let mut media = Media::new().expect("worker");
    media.enable_clock();
    let (output, decoded) = RingBuffer::new(OUTPUT_SLOTS);
    media.output = decoded;
    (media, output)
}

fn send(media: &Media, output: &mut Producer<Output>, pts: i64, payload: Payload) {
    let value = Output {
        epoch: media.epoch,
        pts: Some(pts),
        payload,
    };
    assert!(output.slots() > 0);
    assert!(publish(output, &media.resident, value));
}

fn level(value: f32) -> Payload {
    Payload::Audio(vec![value; 2 * MP2_FRAME_SAMPLES])
}

#[test]
fn sound_and_pictures_ease_back_together_after_a_late_frame() {
    const BLOCK: usize = 480;
    const LATE: usize = 100;
    const HOLD: usize = 10;
    let ticks = (MP2_FRAME_SAMPLES * 90 / 48) as i64;
    let (mut media, mut output) = hand_fed();
    let mut out = ChannelOutputs::default();
    let (mut next, mut played, mut resumed, mut fastest) = (0, 0, None, 1.0_f64);
    for block in 1..=36_000 {
        media.advance(BLOCK, 48_000.0);
        let now = block * BLOCK;
        let held = (LATE..LATE + HOLD).contains(&(now / MP2_FRAME_SAMPLES));
        while !held && next * MP2_FRAME_SAMPLES <= now && output.slots() > 1 {
            send(&media, &mut output, next as i64 * ticks, level(0.5));
            let picture = VideoPicture::default();
            send(
                &media,
                &mut output,
                next as i64 * ticks,
                Payload::Video(picture),
            );
            next += 1;
        }
        media.drain(&mut out);
        assert_eq!(media.audio_frames, media.video_frames);
        fastest = fastest.max(media.clock.as_ref().expect("clock").speed());
        played += out.audio_pcm.len() / 2;
        out.reset();
        if now / MP2_FRAME_SAMPLES == LATE + HOLD + 20 {
            resumed.get_or_insert((now, played));
        }
    }
    let (from, before) = resumed.expect("sound after the gap");
    let elapsed = 36_000 * BLOCK - from;
    assert!((played - before).abs_diff(elapsed) <= 2 * MP2_FRAME_SAMPLES);
    assert!(fastest > 1.001);
    assert_eq!(media.audio_errors, 0);
    let waiting = next - media.audio_frames as usize;
    assert!(waiting <= 4, "{waiting} frames behind");
}

#[test]
fn sound_after_an_overflow_carries_nothing_from_before_it() {
    let (mut media, mut output) = hand_fed();
    let mut out = ChannelOutputs::default();
    send(&media, &mut output, 0, level(0.7));
    media.drain(&mut out);
    assert!(out.audio_pcm.iter().any(|&sample| sample > 0.5));
    media.overflow(false);
    out.reset();
    send(&media, &mut output, 600_000, level(0.0));
    media.drain(&mut out);
    assert_eq!(out.audio_pcm.len(), 2 * MP2_FRAME_SAMPLES);
    assert!(out.audio_pcm.iter().all(|&sample| sample == 0.0));
}

#[test]
fn a_picture_near_its_time_slows_the_easing() {
    const NOW: u64 = 61 * 90_000 + 18_000;
    let speed = |picture: bool| {
        let (mut media, mut output) = hand_fed();
        let mut out = ChannelOutputs::default();
        send(&media, &mut output, 0, level(0.0));
        media.drain(&mut out);
        media.advance(9_600, 48_000.0);
        send(&media, &mut output, 0, level(0.0));
        media.drain(&mut out);
        media.advance(61 * 48_000, 48_000.0);
        send(&media, &mut output, NOW as i64, level(0.0));
        media.drain(&mut out);
        if picture {
            media.push_at(&Codec::H264, &[0; 64], Some(NOW + 1_800), Some(NOW - 1_800));
        }
        media.advance(480, 48_000.0);
        media.clock.as_ref().expect("clock").speed()
    };
    assert!(speed(true) > 1.0);
    assert!(speed(true) < speed(false));
}

#[test]
fn a_refused_picture_is_not_timed() {
    let (mut media, mut output) = hand_fed();
    send(&media, &mut output, 0, level(0.0));
    media.drain(&mut ChannelOutputs::default());
    media.push_at(
        &Codec::H264,
        &vec![0; (PARKED_SLOTS + 1) * CHUNK_BYTES],
        Some(0),
        None,
    );
    assert_eq!(media.video_errors, 1);
    assert!(!media.clock.as_ref().expect("clock").has_pictures());
}

#[test]
fn the_worker_refills_a_buffer_the_dsp_thread_gave_back() {
    let (mut give, mut take) = RingBuffer::new(1);
    let spare: Vec<f32> = Vec::with_capacity(8);
    let address = spare.as_ptr();
    give.push(spare).expect("room");
    let Payload::Audio(pcm) = recycled(Payload::Audio(vec![0.5, -0.5]), &mut take) else {
        panic!("audio");
    };
    assert_eq!(pcm, [0.5, -0.5]);
    assert_eq!(pcm.as_ptr(), address);
}

#[test]
fn length_prefixed_units_stop_at_a_truncated_one() {
    assert_eq!(
        length_prefixed(&[0, 2, 7, 8, 0, 1, 9, 0, 5, 1]),
        [&[7, 8][..], &[9][..]]
    );
}

/// A stream of raw units under a config one of the decoders builds.
struct Framed {
    name: &'static str,
    codec: Codec,
    units: Vec<Vec<u8>>,
}

fn drm_framed(
    name: &'static str,
    fixture: &[u8],
    sbr: bool,
    rate_hz: u32,
    mode: AudioMode,
) -> Framed {
    let config = DrmAudio {
        mode,
        ..drm_config(sbr, rate_hz)
    };
    let (codec, units) = drm_units(&config, fixture);
    Framed { name, codec, units }
}

fn fixture_framed(name: &'static str, config: &[u8], units: &[u8]) -> Framed {
    Framed {
        name,
        codec: Codec::fdk(config, None).expect("codec"),
        units: length_prefixed(units)
            .into_iter()
            .map(<[u8]>::to_vec)
            .collect(),
    }
}

fn hdc_framed() -> Framed {
    let packets = length_prefixed(include_bytes!("../../../fixtures/hd_radio/kut_hd1_hdc.aus"));
    let stereo = hdc::stereo(packets[0]).expect("block type");
    let units = packets
        .into_iter()
        .map(|packet| {
            let mut raw = Vec::new();
            hdc::Rewriter::default()
                .raw_frame(packet, &mut raw)
                .expect("frame");
            raw
        })
        .collect();
    Framed {
        name: "HDC",
        codec: Codec::fdk(&hdc::audio_specific_config(stereo), Some("HDC")).expect("codec"),
        units,
    }
}

/// Every kind of raw unit the decoders hand over: DAB+ AAC-LC, HE-AAC and HE-AAC v2, DRM AAC
/// with and without SBR, xHE-AAC and HDC.
fn framed_streams() -> Vec<Framed> {
    vec![
        fixture_framed(
            "DAB+ AAC-LC 48 kHz",
            include_bytes!("../../../fixtures/broadcast_audio/dab_lc_mono_48k.asc"),
            include_bytes!("../../../fixtures/broadcast_audio/dab_lc_mono_48k.aus"),
        ),
        fixture_framed(
            "DAB+ HE-AAC 48 kHz",
            include_bytes!("../../../fixtures/broadcast_audio/dab_he_stereo_48k.asc"),
            include_bytes!("../../../fixtures/broadcast_audio/dab_he_stereo_48k.aus"),
        ),
        fixture_framed(
            "DAB+ HE-AAC v2 32 kHz",
            include_bytes!("../../../fixtures/broadcast_audio/dab_he_ps_32k.asc"),
            include_bytes!("../../../fixtures/broadcast_audio/dab_he_ps_32k.aus"),
        ),
        drm_framed(
            "DRM AAC 48 kHz",
            include_bytes!("../../../fixtures/drm/drm_lc_mono_48k.drm"),
            false,
            48_000,
            AudioMode::Mono,
        ),
        drm_framed(
            "DRM AAC 24 kHz stereo",
            include_bytes!("../../../fixtures/drm/drm_lc_stereo_24k.drm"),
            false,
            24_000,
            AudioMode::Stereo,
        ),
        drm_framed(
            "DRM HE-AAC 12 kHz",
            include_bytes!("../../../fixtures/drm/drm_he_mono_24k.drm"),
            true,
            12_000,
            AudioMode::Mono,
        ),
        drm_framed(
            "DRM HE-AAC v2 12 kHz",
            include_bytes!("../../../fixtures/drm/drm_he_ps_24k.drm"),
            true,
            12_000,
            AudioMode::ParametricStereo,
        ),
        Framed {
            name: "xHE-AAC",
            codec: Codec::fdk(
                include_bytes!("../../../fixtures/drm/xhe_4to1_pvc_38k.asc"),
                Some("xHE-AAC"),
            )
            .expect("codec"),
            units: length_prefixed(include_bytes!("../../../fixtures/drm/xhe_4to1_pvc_38k.aus"))
                .into_iter()
                .map(<[u8]>::to_vec)
                .collect(),
        },
        hdc_framed(),
    ]
}

#[derive(Clone, Copy, Debug)]
enum Break {
    Nothing,
    Undecodable,
    Lost,
}

const GOOD_UNITS: usize = 8;
/// Output frames a resampler may hold back or drop when its decoder recovers.
const RESAMPLER_SLACK: usize = 32;

/// Output frames that play from the first `count` units of `stream`, the one in the middle
/// preceded by a unit broken as `broken` says.
fn played_frames(stream: &Framed, count: usize, broken: Break) -> usize {
    let mut media = Media::new().expect("worker");
    for (index, unit) in stream.units[..count].iter().enumerate() {
        if index == count / 2 {
            match broken {
                Break::Nothing => {}
                Break::Undecodable => media.push(&stream.codec, &[0xFF; 24], None),
                Break::Lost => media.lose(&stream.codec, 1, "lost"),
            }
        }
        media.push(&stream.codec, unit, None);
    }
    let units = count as u32 + u32::from(!matches!(broken, Break::Nothing));
    let mut out = played(&mut media, |media| {
        media.input_idle() && media.audio_frames + media.audio_errors >= units
    });
    let mut quiet = 0;
    while quiet < 20 {
        let before = out.audio_pcm.len();
        media.drain(&mut out);
        quiet = if out.audio_pcm.len() == before {
            quiet + 1
        } else {
            0
        };
        thread::sleep(Duration::from_millis(1));
    }
    out.audio_pcm.len() / 2
}

#[test]
fn every_framed_codec_keeps_the_time_of_a_unit_that_does_not_play() {
    for stream in framed_streams() {
        let unit = stream.codec.unit_frames().expect("a unit length");
        let whole = played_frames(&stream, GOOD_UNITS, Break::Nothing);
        let half = played_frames(&stream, GOOD_UNITS / 2, Break::Nothing);
        let measured = whole - half;
        let expected = unit * (GOOD_UNITS - GOOD_UNITS / 2);
        assert!(
            measured.abs_diff(expected) <= RESAMPLER_SLACK,
            "{}: units play {measured} frames, not {expected}",
            stream.name
        );
        for broken in [Break::Undecodable, Break::Lost] {
            let frames = played_frames(&stream, GOOD_UNITS, broken);
            assert!(
                frames.abs_diff(whole + unit) <= RESAMPLER_SLACK,
                "{} {broken:?}: {frames} frames, not {whole} + {unit}",
                stream.name
            );
        }
    }
}

#[test]
fn lost_time_fills_its_frames_and_an_unplaced_loss_only_counts() {
    let mut media = Media::new().expect("worker");
    media.lose_time(Duration::from_millis(24), 2, "frame lost");
    media.lose_unplaced(1, "no codec");
    let mut out = ChannelOutputs::default();
    for _ in 0..50 {
        media.drain(&mut out);
        thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(out.audio_pcm.len(), 2 * 1152);
    assert_eq!(media.audio_errors, 3);
    assert_eq!(media.audio_error.as_deref(), Some("no codec"));
}

static BUILT: AtomicUsize = AtomicUsize::new(0);

fn lc_or_refused(config: [u8; 2]) -> Result<Codec, &'static str> {
    BUILT.fetch_add(1, Ordering::Relaxed);
    Codec::fdk(&config, None)
}

#[test]
fn a_codec_cache_builds_once_per_config_and_loses_a_refused_one_unplaced() {
    let mut cache = CodecCache::new(lc_or_refused);
    let lc = [0x11, 0x88];
    assert_eq!(cache.codec(lc).map(Codec::unit_frames), Ok(Some(1024)));
    assert!(cache.codec(lc).is_ok());
    assert_eq!(BUILT.load(Ordering::Relaxed), 1);
    let refused = [0x39, 0x88];
    assert_eq!(cache.codec(refused), Err("Unsupported AAC configuration"));
    assert_eq!(BUILT.load(Ordering::Relaxed), 2);
    let long = [0; sdrmm_codec::aac::MAX_SPECIFIC_CONFIG + 1];
    assert_eq!(
        Codec::fdk(&long, Some("xHE-AAC")),
        Err("Unsupported AAC configuration")
    );
    let mut media = Media::new().expect("worker");
    cache.lose(&mut media, refused, 3, "lost");
    assert_eq!(media.audio_errors, 3);
    assert!(media.input_idle());
}
