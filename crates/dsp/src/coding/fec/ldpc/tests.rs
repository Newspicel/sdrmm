use super::*;

const SIZE: usize = 12;
const BLOCKS: usize = 6;

fn circulant(block: usize, shift: usize) -> Circulant {
    Circulant {
        base: block * SIZE,
        shift,
        open: false,
    }
}

fn layout() -> QcLayout {
    let layers = [
        [(0, 1), (1, 5), (2, 0), (3, 7), (4, 2)],
        [(0, 3), (1, 0), (2, 9), (4, 6), (5, 4)],
        [(1, 2), (2, 4), (3, 11), (4, 1), (5, 8)],
    ]
    .iter()
    .map(|layer| layer.iter().map(|&(b, s)| circulant(b, s)).collect())
    .collect();
    QcLayout::new(SIZE, BLOCKS * SIZE, layers).expect("a layout")
}

fn next(state: &mut u32) -> u32 {
    *state ^= *state << 13;
    *state ^= *state >> 17;
    *state ^= *state << 5;
    *state
}

fn null_space(code: &ParityCheck) -> Vec<Vec<bool>> {
    let n = code.variables();
    let mut rows: Vec<Vec<bool>> = (0..code.checks())
        .map(|check| {
            let mut row = vec![false; n];
            for &variable in code.check(check) {
                row[variable] ^= true;
            }
            row
        })
        .collect();
    let mut pivots = Vec::new();
    let mut rank = 0;
    for column in 0..n {
        let Some(found) = (rank..rows.len()).find(|&row| rows[row][column]) else {
            continue;
        };
        rows.swap(rank, found);
        for row in 0..rows.len() {
            if row != rank && rows[row][column] {
                let pivot = rows[rank].clone();
                for (bit, &other) in rows[row].iter_mut().zip(&pivot) {
                    *bit ^= other;
                }
            }
        }
        pivots.push(column);
        rank += 1;
    }
    (0..n)
        .filter(|column| !pivots.contains(column))
        .map(|free| {
            let mut word = vec![false; n];
            word[free] = true;
            for (row, &pivot) in pivots.iter().enumerate() {
                word[pivot] = rows[row][free];
            }
            word
        })
        .collect()
}

fn codeword(code: &ParityCheck, seed: u32) -> Vec<bool> {
    let mut state = seed | 1;
    let mut word = vec![false; code.variables()];
    for basis in null_space(code) {
        if next(&mut state) & 1 == 1 {
            for (bit, &other) in word.iter_mut().zip(&basis) {
                *bit ^= other;
            }
        }
    }
    word
}

fn llrs(word: &[bool]) -> Vec<f32> {
    word.iter()
        .map(|&bit| if bit { -4.0 } else { 4.0 })
        .collect()
}

fn damaged(word: &[bool], at: usize) -> Vec<f32> {
    let mut received = llrs(word);
    received[at] = -received[at] / 4.0;
    received
}

#[test]
fn the_matrix_grows_to_hold_every_pair() {
    let code = ParityCheck::from_edges(2, 3, &[(2, 0), (0, 4)]);
    assert_eq!((code.checks(), code.variables()), (3, 5));
    assert!(code.variable_edges(3).is_empty());
}

#[test]
fn a_hamming_code_checks_its_words() {
    let edges = [
        (0, 0),
        (0, 1),
        (0, 2),
        (0, 4),
        (1, 1),
        (1, 2),
        (1, 3),
        (1, 5),
        (2, 0),
        (2, 1),
        (2, 3),
        (2, 6),
    ];
    let code = ParityCheck::from_edges(3, 7, &edges);
    assert_eq!((code.checks(), code.variables(), code.edges()), (3, 7, 12));
    assert_eq!(code.check(1), &[1, 2, 3, 5]);
    assert_eq!(code.variable_edges(1).len(), 3);
    let word = [true, false, false, false, true, false, true];
    assert!(code.satisfies(&word));
    let mut broken = word;
    broken[1] ^= true;
    assert_eq!(code.unsatisfied(&broken), 3);
    assert_eq!(code.pairs().count(), 12);
}

#[test]
fn a_circulant_layout_expands_to_its_pairs() {
    let layout = layout();
    let code = layout.parity_check();
    assert_eq!(code.checks(), 3 * SIZE);
    assert_eq!(code.edges(), 15 * SIZE);
    assert_eq!(code.check(0), &[1, 17, 24, 43, 50]);
    let open = Circulant {
        base: 0,
        shift: SIZE - 1,
        open: true,
    };
    assert_eq!(open.variable(0, SIZE), None);
    assert_eq!(open.variable(1, SIZE), Some(0));
    assert!(QcLayout::new(SIZE, SIZE, vec![vec![circulant(1, 0)]]).is_none());
    assert!(QcLayout::new(SIZE, SIZE, vec![vec![circulant(0, SIZE)]]).is_none());
}

#[test]
fn both_schedules_repair_a_weak_error() {
    let code = layout().parity_check();
    let word = codeword(&code, 7);
    assert!(code.satisfies(&word));
    assert!(word.iter().any(|&bit| bit));
    for schedule in [Schedule::Layered, Schedule::Flooding] {
        let mut decoder = MinSum::new(code.clone(), schedule, 0.8);
        assert_eq!(decoder.decode(&llrs(&word), 10), Some(0));
        for at in [0, 23, 71] {
            let iterations = decoder.decode(&damaged(&word, at), 10);
            assert!(iterations.is_some_and(|count| count > 0), "{schedule:?}");
            assert_eq!(decoder.hard(), word.as_slice(), "{schedule:?} {at}");
        }
    }
}

#[test]
fn iterating_by_hand_matches_decode() {
    let code = layout().parity_check();
    let word = codeword(&code, 9);
    let received = damaged(&word, 30);
    let mut driven = MinSum::new(code.clone(), Schedule::Layered, 0.8);
    assert!(driven.load(&received) > 0);
    while driven.iterate(&received) > 0 {}
    let mut automatic = MinSum::new(code, Schedule::Layered, 0.8);
    assert!(automatic.decode(&received, 10).is_some());
    assert_eq!(driven.totals(), automatic.totals());
}

#[test]
fn quasi_cyclic_decoding_repairs_a_weak_error() {
    let layout = layout();
    let code = layout.parity_check();
    let word = codeword(&code, 11);
    let mut decoder = QuasiCyclic::new(layout);
    let mut hard = vec![false; word.len()];
    decoder.load(&llrs(&word), |bit| bit);
    assert_eq!(decoder.run(10), Some(0));
    for at in [5, 40, 66] {
        decoder.load(&damaged(&word, at), |bit| bit);
        assert!(decoder.run(10).is_some_and(|count| count > 0));
        decoder.harden(&mut hard);
        assert_eq!(hard, word, "{at}");
    }
}

#[test]
fn decoding_stops_at_the_first_sweep_that_leaves_a_codeword() {
    let layout = layout();
    let code = layout.parity_check();
    let word = codeword(&code, 11);
    let received = damaged(&word, 40);
    let mut decoder = QuasiCyclic::new(layout);
    decoder.load(&received, |bit| bit);
    let sweeps = decoder.run(10).expect("a weak error is repaired");
    decoder.load(&received, |bit| bit);
    assert_eq!(decoder.run(sweeps - 1), Some(sweeps));
    if let Some(short) = sweeps.checked_sub(2) {
        decoder.load(&received, |bit| bit);
        assert_eq!(decoder.run(short), None);
    }
}

#[test]
fn noise_does_not_converge() {
    let mut decoder = QuasiCyclic::new(layout());
    let mut state = 0x1357_9bdf;
    let noise: Vec<f32> = (0..BLOCKS * SIZE)
        .map(|_| (next(&mut state) >> 16) as f32 / 16_384.0 - 2.0)
        .collect();
    decoder.load(&noise, |bit| bit);
    assert!(decoder.run(20).is_none());
}

fn kernels() -> Vec<Kernel> {
    let mut kernels = vec![Kernel::Scalar, Kernel::Vector];
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            kernels.push(Kernel::Wide);
        }
        if std::arch::is_x86_feature_detected!("avx512bw")
            && std::arch::is_x86_feature_detected!("avx2")
        {
            kernels.push(Kernel::Wide512);
        }
    }
    if !kernels.contains(&Kernel::detect()) {
        kernels.push(Kernel::detect());
    }
    kernels
}

#[test]
fn every_kernel_updates_a_layer_bit_exactly() {
    let mut state = 0x51d;
    for (degree, stride, unit) in [
        (3, 16, 512.0),
        (7, 368, 96.0),
        (11, 368, 3.0),
        (30, 48, 0.0),
    ] {
        let rows = degree * stride;
        let correction = Correction::new(unit);
        let mut sample = || match next(&mut state) % 16 {
            0 => i16::MIN,
            1 => i16::MAX,
            2 => 0,
            3 => -1,
            _ => next(&mut state) as i16,
        };
        let gathered: Vec<i16> = (0..rows).map(|_| sample()).collect();
        let messages: Vec<i16> = (0..rows).map(|_| sample()).collect();
        let outcomes: Vec<_> = kernels()
            .into_iter()
            .map(|kernel| {
                let mut gathered = gathered.clone();
                let mut messages = messages.clone();
                kernel.update(stride, correction, &mut gathered, &mut messages, false);
                (gathered, messages)
            })
            .collect();
        for outcome in &outcomes[1..] {
            assert!(*outcome == outcomes[0], "degree {degree}");
        }
    }
}

const UNIT: f32 = 256.0;

/// What sum-product sends back to each input of one check.
fn sum_product(inputs: &[f32]) -> Vec<f32> {
    (0..inputs.len())
        .map(|skipped| {
            let product: f64 = inputs
                .iter()
                .enumerate()
                .filter(|&(index, _)| index != skipped)
                .map(|(_, &input)| (f64::from(input) / 2.0).tanh())
                .product();
            (2.0 * product.atanh()) as f32
        })
        .collect()
}

/// The messages every kernel sends back to `inputs`, one check wide, in log-likelihood ratios.
fn check_messages(inputs: &[f32]) -> Vec<f32> {
    let stride = 16;
    let rows = inputs.len() * stride;
    let outcomes: Vec<Vec<i16>> = kernels()
        .into_iter()
        .map(|kernel| {
            let mut gathered: Vec<i16> = inputs
                .iter()
                .flat_map(|&input| [(input * UNIT).round() as i16; 16])
                .collect();
            let mut messages = vec![0; rows];
            kernel.update(
                stride,
                Correction::new(UNIT),
                &mut gathered,
                &mut messages,
                false,
            );
            let mut gathered_first: Vec<i16> = inputs
                .iter()
                .flat_map(|&input| [(input * UNIT).round() as i16; 16])
                .collect();
            let mut messages_first = vec![123; rows];
            kernel.update(
                stride,
                Correction::new(UNIT),
                &mut gathered_first,
                &mut messages_first,
                true,
            );
            assert_eq!(gathered_first, gathered);
            assert_eq!(messages_first, messages);
            messages
        })
        .collect();
    for outcome in &outcomes[1..] {
        assert_eq!(outcome, &outcomes[0]);
    }
    outcomes[0]
        .iter()
        .step_by(stride)
        .map(|&message| f32::from(message) / UNIT)
        .collect()
}

#[test]
fn a_check_of_up_to_four_sends_close_to_what_sum_product_would() {
    for inputs in [
        vec![0.3, -0.5, 0.8],
        vec![0.2, 0.2, -0.2, 0.2],
        vec![-1.5, 0.4, 2.5, -0.9],
        vec![3.0, -6.0, 0.1, 9.0],
        vec![12.0, 14.0, -13.0, 40.0],
    ] {
        let sent = check_messages(&inputs);
        for (index, (sent, exact)) in sent.iter().zip(sum_product(&inputs)).enumerate() {
            assert!(
                (sent - exact).abs() < 0.2,
                "{inputs:?} input {index}: {sent} for {exact}"
            );
        }
    }
}

#[test]
fn a_wide_check_never_sends_more_than_min_sum_nor_less_than_sum_product() {
    let inputs = [0.9, -2.0, 1.4, 3.3, -0.6, 2.8, 5.0, -1.1, 4.2];
    let sent = check_messages(&inputs);
    for (index, (sent, exact)) in sent.iter().zip(sum_product(&inputs)).enumerate() {
        let weakest_other = inputs
            .iter()
            .enumerate()
            .filter(|&(other, _)| other != index)
            .map(|(_, input)| input.abs())
            .fold(f32::MAX, f32::min);
        assert!(sent.abs() <= weakest_other, "input {index}: {sent}");
        assert!(sent.abs() >= exact.abs() - 0.05, "input {index}: {sent}");
        assert_eq!(sent.is_sign_negative(), exact.is_sign_negative());
    }
}

#[test]
fn a_zero_correction_leaves_plain_min_sum() {
    assert_eq!(Correction::new(0.0), Correction::default());
    assert_ne!(Correction::new(512.0), Correction::new(256.0));
    let mut gathered = [500i16, -700, 600, 900];
    let mut messages = [0; 4];
    Kernel::Scalar.update(
        1,
        Correction::default(),
        &mut gathered,
        &mut messages,
        false,
    );
    assert_eq!(messages, [-600, 500, -500, -500]);
    assert_eq!(gathered, messages);
}
