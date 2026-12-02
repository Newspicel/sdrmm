use sdrmm_dsp::coding::fec::ldpc::{Circulant, QcLayout};

use super::GROUP;

/// The parity checks of a code word in [`super::Order::ParityInterleaved`] order, one
/// circulant layer per row of each parity part. Row `lane` of staircase layer `t` is
/// check `Q1 * lane + t` of the standard's numbering and identity layer `t` check
/// `M1 + Q2 * lane + t`, which turns every table entry into one circulant.
pub(super) fn build(
    length: usize,
    information: usize,
    staircase: usize,
    rows: &[&[u16]],
) -> Option<QcLayout> {
    let parity = length.checked_sub(information)?;
    let identity = parity.checked_sub(staircase)?;
    if [information, staircase, identity]
        .iter()
        .any(|size| !size.is_multiple_of(GROUP))
        || staircase == 0
    {
        return None;
    }
    let first = staircase / GROUP;
    let second = identity / GROUP;
    let coded_rows = (information + if second > 0 { staircase } else { 0 }) / GROUP;
    if rows.len() != coded_rows {
        return None;
    }
    let mut layers: Vec<Vec<Circulant>> = vec![Vec::new(); first + second];
    for (group, row) in rows.iter().enumerate() {
        let parity_row = group * GROUP >= information;
        for &address in *row {
            let address = usize::from(address);
            let (layer, offset) = if address < staircase && !parity_row {
                (address % first, address / first)
            } else if address >= staircase && address < parity {
                let offset = address - staircase;
                (first + offset % second, offset / second)
            } else {
                return None;
            };
            layers[layer].push(Circulant {
                base: group * GROUP,
                shift: (GROUP - offset) % GROUP,
                open: false,
            });
        }
    }
    for (layer, circulants) in layers.iter_mut().enumerate() {
        if layer < first {
            circulants.extend(accumulator(information, first, layer));
        } else {
            circulants.push(Circulant {
                base: information + staircase + (layer - first) * GROUP,
                shift: 0,
                open: false,
            });
        }
    }
    QcLayout::new(GROUP, length, layers)
}

/// The two circulants of staircase layer `layer`: its own parity bits and the ones before
/// them, which for the first layer are the last layer's, one lane back.
fn accumulator(information: usize, layers: usize, layer: usize) -> [Circulant; 2] {
    let own = information + layer * GROUP;
    let previous = if layer == 0 {
        Circulant {
            base: information + (layers - 1) * GROUP,
            shift: GROUP - 1,
            open: true,
        }
    } else {
        Circulant {
            base: own - GROUP,
            shift: 0,
            open: false,
        }
    };
    [
        Circulant {
            base: own,
            shift: 0,
            open: false,
        },
        previous,
    ]
}
