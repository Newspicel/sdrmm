use super::{
    Cohere, Style,
    chunks::{chunks, join},
    decoder::repeating_tail,
};
use crate::{
    audio::speech::{Recogniser, SAMPLE_RATE_HZ, SpeechError, tests::fixture_audio},
    math::neural::Graph,
};

const TINY: &[u8] = include_bytes!("../fixtures/cohere-tiny.sdrmmnn");
const RATE: usize = SAMPLE_RATE_HZ as usize;

fn tiny() -> Cohere {
    Cohere::load(TINY.to_vec()).unwrap()
}

fn numbers(value: &serde_json::Value) -> Vec<f64> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect()
}

#[test]
fn a_tiny_model_matches_the_transformers_reference() {
    let model = tiny();
    let expected: serde_json::Value =
        serde_json::from_str(include_str!("../fixtures/cohere-expected.json")).unwrap();
    let pcm = fixture_audio();
    let (encoded, frames) = model.encode(&pcm, 2).unwrap();
    assert_eq!(frames as u64, expected["frames"].as_u64().unwrap());
    let want = numbers(&expected["encoded"]);
    assert_eq!(encoded.len(), want.len());
    let worst = encoded
        .iter()
        .zip(&want)
        .map(|(&a, &b)| (f64::from(a) - b).abs())
        .fold(0.0, f64::max);
    assert!(worst < 1e-3, "encoder drifts {worst} from the reference");
    let prompt = model.prompt_for(Style::default()).unwrap();
    let tokens: Vec<f64> = model
        .tokens(&pcm, &prompt, 1)
        .unwrap()
        .into_iter()
        .map(|t| t as f64)
        .collect();
    assert_eq!(tokens, numbers(&expected["tokens"]));
}

#[test]
fn threads_do_not_change_the_text() {
    let model = tiny();
    let pcm = fixture_audio();
    let prompt = model.prompt_for(Style::default()).unwrap();
    assert_eq!(
        model.tokens(&pcm, &prompt, 1).unwrap(),
        model.tokens(&pcm, &prompt, 5).unwrap()
    );
}

#[test]
fn the_prompt_ends_in_the_mode_and_the_language() {
    let model = tiny();
    assert_eq!(
        model.prompt_for(Style::default()).unwrap(),
        [12, 6, 4, 5, 10, 7]
    );
    let german = Style {
        language: Some("de"),
        clean: true,
    };
    assert_eq!(model.prompt_for(german).unwrap(), [12, 6, 4, 5, 11, 9]);
    assert_eq!(model.languages().collect::<Vec<_>>(), ["de", "en"]);
    let klingon = Style {
        language: Some("tlh"),
        clean: false,
    };
    assert!(matches!(
        model.prompt_for(klingon),
        Err(SpeechError::Model(_))
    ));
}

#[test]
fn silence_too_short_to_frame_is_no_text() {
    assert_eq!(tiny().transcribe(&[0.0; 100], 1).unwrap(), "");
}

#[test]
fn a_long_clip_is_cut_in_its_quietest_tenth_before_35_s() {
    let mut pcm: Vec<f32> = (0..80 * RATE).map(|n| (n as f32 * 0.05).sin()).collect();
    let gap = 32 * RATE..32 * RATE + RATE / 10;
    pcm[gap.clone()].fill(0.0);
    let parts = chunks(&pcm);
    assert_eq!(parts[0].len(), gap.start);
    assert!(parts.iter().all(|part| part.len() <= 35 * RATE));
    assert_eq!(
        parts.iter().map(|part| part.len()).sum::<usize>(),
        pcm.len()
    );
    assert_eq!(chunks(&pcm[..35 * RATE]).len(), 1);
}

#[test]
fn chunk_texts_join_with_a_space_unless_both_sides_write_none() {
    let texts = ["Hello".to_owned(), String::new(), " world ".to_owned()];
    assert_eq!(join(&texts), "Hello world");
    assert_eq!(join(&["你好".to_owned(), "世界".to_owned()]), "你好世界");
    assert_eq!(join(&["你好".to_owned(), "GPS".to_owned()]), "你好 GPS");
}

#[test]
fn a_recogniser_runs_the_family_its_file_names() {
    assert!(matches!(
        Recogniser::load(TINY.to_vec()),
        Ok(Recogniser::Cohere(_))
    ));
    let parakeet = include_bytes!("../fixtures/tiny.sdrmmnn").to_vec();
    assert!(matches!(
        Recogniser::load(parakeet),
        Ok(Recogniser::Parakeet(_))
    ));
    assert!(Recogniser::load(b"SDRMMNN1".to_vec()).is_err());
}

fn with_meta(key: &str, value: &str) -> Vec<u8> {
    let mut graph = Graph::decode(TINY).unwrap();
    for (name, held) in &mut graph.meta {
        if name == key {
            *held = value.into();
        }
    }
    graph.encode()
}

#[test]
fn a_model_whose_shapes_do_not_fit_is_refused_at_load() {
    for (key, value) in [
        ("decoder_heads", "3"),
        ("heads", "0"),
        ("eos", "999"),
        ("prompt", "12,6,4,999"),
        ("mel_bands", "64"),
    ] {
        assert!(
            matches!(
                Cohere::load(with_meta(key, value)),
                Err(SpeechError::Model(_))
            ),
            "{key} = {value} loaded"
        );
    }
    assert!(Cohere::load(include_bytes!("../fixtures/tiny.sdrmmnn").to_vec()).is_err());
}

#[test]
fn repetition_guard_catches_degenerate_loops_without_false_positives() {
    let normal = vec![1, 2, 3, 4, 1, 2, 3, 4];
    assert_eq!(repeating_tail(&normal), None);
    let mut stuck_single = vec![5, 6];
    stuck_single.extend([9; 8]);
    assert_eq!(repeating_tail(&stuck_single), Some(3));
    let mut stuck_phrase = vec![10];
    for _ in 0..5 {
        stuck_phrase.extend([1, 2, 3]);
    }
    assert_eq!(repeating_tail(&stuck_phrase), Some(4));
}
