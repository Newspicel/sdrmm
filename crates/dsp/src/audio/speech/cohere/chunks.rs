use crate::audio::speech::SAMPLE_RATE_HZ;

const RATE: usize = SAMPLE_RATE_HZ as usize;
/// The longest stretch Cohere hears at once.
const COHERE_CHUNK_SECS: usize = 35;
/// How far before the limit a cut may fall.
const SEARCH: usize = 5 * RATE;
const ENERGY_WINDOW: usize = RATE / 10;

/// `pcm` cut into stretches of at most 35 s, each cut at the quietest tenth of a second in
/// the five seconds before the limit, as the model's own processor cuts long audio.
pub(super) fn chunks(pcm: &[f32]) -> Vec<&[f32]> {
    chunks_of(pcm, COHERE_CHUNK_SECS)
}

/// `pcm` cut into stretches of at most `max_seconds`, each cut at the quietest tenth of a second
/// in the five seconds before the limit.
pub(in crate::audio::speech) fn chunks_of(pcm: &[f32], max_seconds: usize) -> Vec<&[f32]> {
    let limit = max_seconds * RATE;
    if pcm.len() <= limit {
        return vec![pcm];
    }
    let search = SEARCH.min(limit / 2);
    let mut out = Vec::new();
    let mut start = 0;
    while start < pcm.len() {
        if start + limit >= pcm.len() {
            out.push(&pcm[start..]);
            break;
        }
        let cut = quietest(pcm, start + limit - search, start + limit).max(start + 1);
        out.push(&pcm[start..cut]);
        start = cut;
    }
    out
}

fn quietest(pcm: &[f32], from: usize, to: usize) -> usize {
    let segment = &pcm[from..to];
    if segment.len() <= ENERGY_WINDOW {
        return usize::midpoint(from, to);
    }
    let energy = |window: &[f32]| window.iter().map(|&x| x * x).sum::<f32>();
    (0..segment.len() - ENERGY_WINDOW)
        .step_by(ENERGY_WINDOW)
        .map(|at| (at, energy(&segment[at..at + ENERGY_WINDOW])))
        .fold((0, f32::INFINITY), |best, (at, power)| {
            if power < best.1 { (at, power) } else { best }
        })
        .0
        + from
}

/// The chunks' texts as one, with no space where two scripts that write none meet.
pub(super) fn join(texts: &[String]) -> String {
    let mut out = String::new();
    for text in texts
        .iter()
        .map(|text| text.trim())
        .filter(|text| !text.is_empty())
    {
        let joins_unspaced = out.chars().next_back().is_some_and(unspaced)
            && text.chars().next().is_some_and(unspaced);
        if !out.is_empty() && !joins_unspaced {
            out.push(' ');
        }
        out.push_str(text);
    }
    out
}

/// Chinese and Japanese letters, written without spaces between words.
fn unspaced(letter: char) -> bool {
    matches!(u32::from(letter),
        0x3040..=0x30FF | 0x31F0..=0x31FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF
        | 0xFF66..=0xFF9F | 0x20000..=0x2FA1F)
}
