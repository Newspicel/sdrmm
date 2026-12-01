use super::{encode::drm_frame, *};

pub(crate) fn access_units(mut bytes: &[u8]) -> Vec<&[u8]> {
    let mut units = Vec::new();
    while bytes.len() >= 2 {
        let size = usize::from(u16::from_be_bytes([bytes[0], bytes[1]]));
        units.push(&bytes[2..2 + size]);
        bytes = &bytes[2 + size..];
    }
    units
}

fn standard(frame: &[u8], config: &AudioConfig) -> Result<Vec<u8>, &'static str> {
    let mut raw = Vec::new();
    Rewriter::default().raw_frame(frame, config, &mut raw)?;
    Ok(raw)
}

pub(crate) fn config(sbr: bool, mode: AudioMode, rate_hz: u32) -> AudioConfig {
    AudioConfig {
        coding: Coding::Aac,
        sbr,
        mode,
        rate_hz,
        rate_code: 0,
        text: false,
        surround: 0,
        config: [0; MAX_CONFIG],
        config_length: 0,
    }
}

fn fixtures() -> [(&'static [u8], AudioConfig); 4] {
    [
        (
            include_bytes!("../../../../fixtures/drm/drm_he_mono_24k.aus"),
            config(true, AudioMode::Mono, 12_000),
        ),
        (
            include_bytes!("../../../../fixtures/drm/drm_he_ps_24k.aus"),
            config(true, AudioMode::ParametricStereo, 12_000),
        ),
        (
            include_bytes!("../../../../fixtures/drm/drm_lc_stereo_24k.aus"),
            config(false, AudioMode::Stereo, 24_000),
        ),
        (
            include_bytes!("../../../../fixtures/drm/drm_lc_mono_48k.aus"),
            config(false, AudioMode::Mono, 48_000),
        ),
    ]
}

fn spectrum(element: &encode::Element) -> Vec<(u8, u16, u64, u8)> {
    element
        .channels
        .iter()
        .flat_map(|channel| {
            let mut words: Vec<_> = channel
                .words
                .iter()
                .map(|word| (word.window, word.line, word.bits, word.length))
                .collect();
            words.sort_unstable();
            words
        })
        .collect()
}

#[test]
fn drm_frames_convert_back_to_the_same_spectrum() {
    for (source, config) in fixtures() {
        for unit in access_units(source) {
            let frame = drm_frame(unit, &config).expect("a DRM frame");
            let block = standard(&frame, &config).expect("a standard block");
            let original = encode::read_element(unit, &config).expect("source parses");
            let converted = encode::read_element(&block, &config).expect("result parses");
            assert_eq!(spectrum(&original), spectrum(&converted));
            assert_eq!(original.info, converted.info);
            assert_eq!(original.ms, converted.ms);
            assert!(converted.sbr.starts_with(&original.sbr));
            assert_eq!(config.sbr, !original.sbr.is_empty());
        }
    }
}

/// The frames [`write_drm_frame_fixtures`] recorded from each source, in the order of
/// [`fixtures`].
const RECORDED: [&[u8]; 4] = [
    include_bytes!("../../../../fixtures/drm/drm_he_mono_24k.drm"),
    include_bytes!("../../../../fixtures/drm/drm_he_ps_24k.drm"),
    include_bytes!("../../../../fixtures/drm/drm_lc_stereo_24k.drm"),
    include_bytes!("../../../../fixtures/drm/drm_lc_mono_48k.drm"),
];

#[test]
fn the_recorded_frames_are_still_what_each_source_encodes_to() {
    for ((source, config), recorded) in fixtures().into_iter().zip(RECORDED) {
        let frames = access_units(recorded);
        let units = access_units(source);
        assert_eq!(frames.len(), units.len());
        for (unit, frame) in units.into_iter().zip(frames) {
            assert_eq!(drm_frame(unit, &config).as_deref(), Ok(frame));
        }
    }
}

#[test]
fn recorded_frames_are_rewritten_without_allocating() {
    let mut rewriter = Rewriter::default();
    let mut raw = Vec::with_capacity(1024);
    let mut rewritten = 0;
    for ((_, config), recorded) in fixtures().into_iter().zip(RECORDED) {
        for frame in access_units(recorded) {
            sdrmm_test_support::assert_no_alloc("a DRM AAC frame", || {
                assert_eq!(rewriter.raw_frame(frame, &config, &mut raw), Ok(()));
            });
            assert_eq!(Ok(raw.clone()), standard(frame, &config));
            rewritten += 1;
        }
    }
    assert!(rewritten > 40, "{rewritten}");
}

#[test]
fn a_refused_frame_leaves_nothing_written_and_the_room_kept() {
    let (_, config) = fixtures()[3];
    let frame = access_units(RECORDED[3])[0];
    let mut rewriter = Rewriter::default();
    let mut raw = Vec::new();
    assert_eq!(rewriter.raw_frame(frame, &config, &mut raw), Ok(()));
    let (room, written) = (raw.capacity(), raw.clone());
    let cut = &frame[..frame.len() / 2];
    assert!(rewriter.raw_frame(cut, &config, &mut raw).is_err());
    assert!(raw.is_empty());
    assert_eq!(
        rewriter.raw_frame(&[], &config, &mut raw),
        Err("Empty DRM AAC frame")
    );
    let xhe = AudioConfig {
        coding: Coding::Xhe,
        ..config
    };
    assert!(rewriter.raw_frame(frame, &xhe, &mut raw).is_err());
    assert_eq!(rewriter.raw_frame(frame, &config, &mut raw), Ok(()));
    assert_eq!((raw.capacity(), raw), (room, written));
}

#[test]
fn a_fill_element_longer_than_the_unit_is_rejected() {
    let config = config(false, AudioMode::Mono, 48_000);
    assert!(encode::read_element(&[0b1101_1110, 0x00], &config).is_none());
    assert!(encode::read_element(&[0b1100_0101, 0b1010_0000], &config).is_none());
}

#[test]
fn a_flipped_side_information_bit_fails_the_frame_crc() {
    let (source, config) = fixtures()[0];
    let unit = access_units(source)[3];
    let mut frame = drm_frame(unit, &config).expect("a DRM frame");
    frame[2] ^= 0x01;
    assert_eq!(standard(&frame, &config), Err("DRM AAC frame CRC failure"));
}

#[test]
fn damaged_spectral_data_is_reported() {
    let (source, config) = fixtures()[2];
    let mut damaged = 0;
    for unit in access_units(source) {
        let mut frame = drm_frame(unit, &config).expect("a DRM frame");
        let end = frame.len() - 1;
        for byte in &mut frame[end - 8..end] {
            *byte ^= 0xA5;
        }
        if standard(&frame, &config).is_err() {
            damaged += 1;
        }
    }
    assert!(damaged > 0);
}

#[test]
#[ignore = "writes fixtures/drm/*.drm; run with SDRMM_WRITE_FIXTURES=1"]
fn write_drm_frame_fixtures() {
    assert_eq!(
        std::env::var("SDRMM_WRITE_FIXTURES").as_deref(),
        Ok("1"),
        "set SDRMM_WRITE_FIXTURES=1 to overwrite fixtures/drm/*.drm"
    );
    let names = [
        "drm_he_mono_24k",
        "drm_he_ps_24k",
        "drm_lc_stereo_24k",
        "drm_lc_mono_48k",
    ];
    for ((source, config), name) in fixtures().into_iter().zip(names) {
        let mut bytes = Vec::new();
        for unit in access_units(source) {
            let frame = drm_frame(unit, &config).expect("a DRM frame");
            bytes.extend_from_slice(&(frame.len() as u16).to_be_bytes());
            bytes.extend_from_slice(&frame);
        }
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/drm")
            .join(format!("{name}.drm"));
        std::fs::write(path, bytes).expect("fixture written");
    }
}
