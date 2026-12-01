use super::*;
use crate::synth;

const HEADER: &str = "ZCZC-WXR-TOR-048201+0030-1232200-KEC55/NW-";
const LATER: u64 = WINDOW_SAMPLES + 1;

fn framed(bits: &[bool]) -> Vec<String> {
    let mut framer = Framer::default();
    bits.iter()
        .filter_map(|&bit| {
            let burst = framer.push(if bit { 1.0 } else { -1.0 })?;
            burst.text.map(str::to_owned)
        })
        .collect()
}

fn soft(text: &str) -> Vec<f32> {
    text.bytes()
        .flat_map(|byte| (0..8).map(move |bit| if byte >> bit & 1 == 1 { 1.0 } else { -1.0 }))
        .collect()
}

fn hear(bursts: &mut Bursts, at: u64, text: &str) {
    bursts.received(
        at,
        Burst {
            soft: &soft(text),
            text: Some(text),
        },
    );
}

#[test]
fn the_preamble_sync_word_is_the_air_order_of_the_preamble_byte() {
    assert_eq!(preamble_word(1), 0xd5);
    assert_eq!(preamble_word(4), 0xd5d5_d5d5);
}

#[test]
fn a_preamble_and_header_frame_into_the_header_text() {
    assert_eq!(framed(&synth::same::bits(HEADER)), vec![HEADER.to_owned()]);
}

#[test]
fn back_to_back_bursts_each_frame() {
    let mut bits = synth::same::bits(HEADER);
    bits.extend(synth::same::bits("NNNN"));
    assert_eq!(framed(&bits), vec![HEADER.to_owned(), "NNNN".to_owned()]);
}

#[test]
fn a_preamble_with_nothing_after_it_frames_nothing() {
    assert!(framed(&synth::same::bits("")).is_empty());
}

#[test]
fn a_preamble_followed_by_rubbish_frames_nothing() {
    assert!(framed(&synth::same::bits("ZZZZ-NOT-A-HEADER")).is_empty());
}

#[test]
fn a_header_longer_than_the_grammar_allows_is_abandoned() {
    let long = format!("ZCZC{}", "-".repeat(same::MAX_HEADER_LEN));
    assert!(framed(&synth::same::bits(&long)).is_empty());
}

#[test]
fn bits_without_a_preamble_frame_nothing() {
    let bits = HEADER
        .bytes()
        .flat_map(|byte| (0..8).map(move |bit| byte >> bit & 1 == 1))
        .collect::<Vec<_>>();
    assert!(framed(&bits).is_empty());
}

#[test]
fn two_matching_copies_settle_the_header() {
    let mut bursts = Bursts::default();
    hear(&mut bursts, 0, HEADER);
    assert!(bursts.take().is_empty());
    hear(&mut bursts, 1_000, HEADER);
    let settled = bursts.take();
    assert_eq!(settled.len(), 1);
    assert_eq!(settled[0].copies, 2);
    assert_eq!(bursts.lost.rejected(), 0);
}

#[test]
fn a_third_copy_of_a_settled_header_is_not_logged_again() {
    let mut bursts = Bursts::default();
    hear(&mut bursts, 0, HEADER);
    hear(&mut bursts, 1_000, HEADER);
    assert_eq!(bursts.take().len(), 1);
    hear(&mut bursts, 2_000, HEADER);
    assert!(bursts.take().is_empty());
    bursts.expire(LATER);
    assert_eq!(bursts.lost.rejected(), 0);
}

#[test]
fn three_copies_that_differ_in_one_byte_settle_by_their_sum() {
    let mut bursts = Bursts::default();
    let bent = |at: usize, to: char| {
        let mut text = HEADER.to_owned();
        text.replace_range(at..=at, &to.to_string());
        text
    };
    hear(&mut bursts, 0, &bent(5, 'X'));
    hear(&mut bursts, 1_000, HEADER);
    hear(&mut bursts, 2_000, &bent(9, 'Y'));
    let settled = bursts.take();
    assert_eq!(settled.len(), 1);
    assert_eq!(settled[0].raw, HEADER);
    assert_eq!(settled[0].copies, 3);
    assert_eq!(bursts.lost.rejected(), 0);
}

#[test]
fn three_copies_that_sum_to_no_header_are_rejected() {
    let mut bursts = Bursts::default();
    for (at, byte) in [(0, '!'), (1_000, '"'), (2_000, '$')] {
        let mut text = HEADER.to_owned();
        text.replace_range(4..5, &byte.to_string());
        hear(&mut bursts, at, &text);
    }
    assert!(bursts.take().is_empty());
    assert_eq!(bursts.lost.rejected(), 1);
}

#[test]
fn a_lone_copy_is_rejected_once_its_window_closes() {
    let mut bursts = Bursts::default();
    hear(&mut bursts, 0, HEADER);
    bursts.expire(WINDOW_SAMPLES);
    assert_eq!(bursts.lost.rejected(), 0);
    bursts.expire(LATER);
    assert_eq!(bursts.lost.rejected(), 1);
    assert!(bursts.take().is_empty());
}

#[test]
fn copies_further_apart_than_the_window_never_settle() {
    let mut bursts = Bursts::default();
    hear(&mut bursts, 0, HEADER);
    hear(&mut bursts, LATER, HEADER);
    assert!(bursts.take().is_empty());
    assert_eq!(bursts.lost.rejected(), 1);
}

#[test]
fn a_confident_copy_outweighs_two_weak_damaged_ones() {
    let mut damaged = soft(HEADER);
    damaged[8 * 10 + 7] = 0.2;
    let weak = Burst {
        soft: &damaged,
        text: None,
    };
    let mut bursts = Bursts::default();
    bursts.received(0, weak);
    bursts.received(1_000, weak);
    hear(&mut bursts, 2_000, HEADER);
    let settled = bursts.take();
    assert_eq!(settled.len(), 1);
    assert_eq!(settled[0].raw, HEADER);
    assert_eq!(settled[0].copies, 3);
}

#[test]
fn a_damaged_burst_is_kept_whole_for_summing() {
    let mut bits = synth::same::bits(HEADER);
    let at = bits.len() - 8 * 5 + 7;
    bits[at] = !bits[at];
    let mut framer = Framer::default();
    for &bit in &bits {
        assert!(framer.push(if bit { 1.0 } else { -1.0 }).is_none());
    }
    let filled = (0..MAX_BITS).find(|_| framer.push(-1.0).is_some());
    assert!(filled.is_some(), "the header runs to its longest");
    let burst = framer.collect.burst();
    assert_eq!(burst.text, None);
    assert_eq!(burst.soft.len(), MAX_BITS);
    assert_eq!(read(&burst.soft[..8 * HEADER.len()]), None);
    assert_eq!(&burst.soft[..8 * 4], &soft("ZCZC")[..]);
}

#[test]
fn a_header_cut_short_by_a_new_preamble_is_handed_out_unread() {
    let mut bits = synth::same::bits(&HEADER[..20]);
    bits.extend(synth::same::bits(HEADER));
    let mut framer = Framer::default();
    let mut bursts = Vec::new();
    for bit in bits {
        if let Some(burst) = framer.push(if bit { 1.0 } else { -1.0 }) {
            bursts.push((burst.soft.len(), burst.text.map(str::to_owned)));
        }
    }
    assert_eq!(bursts.len(), 2);
    assert_eq!(bursts[0].1, None);
    assert!(bursts[0].0 >= 8 * 20, "{} bits kept", bursts[0].0);
    assert_eq!(bursts[1].1.as_deref(), Some(HEADER));
}

#[test]
fn summing_keeps_the_longest_copy() {
    let mut summed = vec![9.0; 3];
    combine(
        [[1.0, -1.0].as_slice(), [1.0].as_slice()].into_iter(),
        &mut summed,
    );
    assert_eq!(summed, vec![2.0, -1.0]);
}

#[test]
fn settling_and_summing_grow_nothing() {
    let mut bursts = Bursts::default();
    let room = |bursts: &Bursts| {
        (
            bursts.seen.capacity(),
            bursts.settled.capacity(),
            bursts.sum.capacity(),
        )
    };
    let held = room(&bursts);
    for round in 0..2 * MAX_SETTLED as u64 {
        let text = format!("ZCZC-WXR-TOR-0481{round:02}+0030-1232200-KEC55/NW-");
        hear(&mut bursts, round * 10, &text);
        hear(&mut bursts, round * 10 + 1, &text);
        for byte in ['!', '"', '$'] {
            let mut bent = HEADER.to_owned();
            bent.replace_range(4..5, &byte.to_string());
            hear(&mut bursts, round * 10 + 2, &bent);
        }
    }
    assert_eq!(bursts.take().len(), 2 * MAX_SETTLED);
    assert_eq!(bursts.settled.len(), MAX_SETTLED);
    assert_eq!(room(&bursts), held);
}
