//! Where each coded byte lands among the data symbols (A/53 Part 2 5.2.4, Table 5.2).
//!
//! Twelve trellis coders take bytes in turn and send their symbols in turn, data symbol `i` of
//! data segment `n` from coder `(4n + i) mod 12`. Bytes reach the coders twelve at a time: the
//! chunk of bytes `12c..12c + 12` feeds data symbols `48c..48c + 48`, its first byte going to the
//! coder of symbol `48c` and the rest to the coders after it, each byte sent as four symbols, its
//! most significant bit pair first. The pattern repeats every twelve data segments.

use super::{CODEWORD, DATA_SYMBOLS};

pub const CODERS: usize = 12;
/// Data segments after which the layout repeats; a field holds 26 such blocks.
pub const BLOCK_SEGMENTS: usize = 12;
pub const BLOCK_SYMBOLS: usize = BLOCK_SEGMENTS * DATA_SYMBOLS;
pub const BLOCK_BYTES: usize = BLOCK_SEGMENTS * CODEWORD;
/// Data symbols one chunk of [`CODERS`] bytes fills.
pub const CHUNK_SYMBOLS: usize = 4 * CODERS;

/// For each data symbol of a block, `4 * byte + pair`: the block byte it carries and which of
/// its bit pairs, 0 for bits 7 and 6.
pub static LAYOUT: [u16; BLOCK_SYMBOLS] = layout();

/// The coder that sends data symbol `symbol` of data segment `segment` of a field.
#[must_use]
pub const fn coder(segment: usize, symbol: usize) -> usize {
    (4 * segment + symbol) % CODERS
}

#[allow(
    clippy::large_stack_arrays,
    reason = "evaluated at compile time into a static"
)]
const fn layout() -> [u16; BLOCK_SYMBOLS] {
    let mut table = [0u16; BLOCK_SYMBOLS];
    let mut position = 0;
    while position < BLOCK_SYMBOLS {
        let chunk = position / CHUNK_SYMBOLS;
        let first = chunk * CHUNK_SYMBOLS;
        let lead = coder(first / DATA_SYMBOLS, first % DATA_SYMBOLS);
        let own = coder(position / DATA_SYMBOLS, position % DATA_SYMBOLS);
        let byte = chunk * CODERS + (own + CODERS - lead) % CODERS;
        let pair = (position - first) / CODERS;
        table[position] = (byte * 4 + pair) as u16;
        position += 1;
    }
    table
}

/// Block bytes whose symbols all lie in the first `segments` data segments of a block.
#[must_use]
pub const fn bytes_done(segments: usize) -> usize {
    segments * DATA_SYMBOLS / CHUNK_SYMBOLS * CODERS
}

#[cfg(test)]
mod tests;
