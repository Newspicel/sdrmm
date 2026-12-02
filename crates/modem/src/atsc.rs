//! ATSC 1.0 terrestrial transmission, A/53 Part 2: 8-VSB with its randomizer, RS(207,187),
//! 52-segment byte interleaver and twelve interleaved trellis coders, framed in 832-symbol
//! segments and 313-segment fields.

pub mod decoder;
pub mod encoder;
pub mod field_sync;
pub mod layout;
pub mod randomizer;
pub mod trellis;

pub use decoder::{Decoder, Statistics};
pub use encoder::Encoder;

/// Symbols a second, 4.5 MHz × 684 / 286.
pub const SYMBOL_RATE: f64 = 4.5e6 * 684.0 / 286.0;
/// Where the pilot sits from the channel centre, a quarter of the symbol rate below it.
pub const PILOT_OFFSET_HZ: f64 = -SYMBOL_RATE / 4.0;
/// The DC level the pilot adds to every symbol.
pub const PILOT: f32 = 1.25;
/// Symbols in a segment, the segment sync included.
pub const SEGMENT: usize = 832;
/// The binary segment sync that opens every segment and stands for the MPEG sync byte.
pub const SEGMENT_SYNC: [f32; 4] = [5.0, -5.0, -5.0, 5.0];
/// Trellis coded symbols after the segment sync.
pub const DATA_SYMBOLS: usize = SEGMENT - SEGMENT_SYNC.len();
/// Segments in a field: one field sync and [`DATA_SEGMENTS`].
pub const FIELD_SEGMENTS: usize = 313;
pub const DATA_SEGMENTS: usize = FIELD_SEGMENTS - 1;
/// A transport packet.
pub const PACKET: usize = 188;
/// The Reed-Solomon word a data segment carries: a packet without its sync byte, and parity.
pub const CODEWORD: usize = 207;
pub const PAYLOAD: usize = PACKET - 1;
pub const PARITY: usize = CODEWORD - PAYLOAD;
/// Coded bytes in the data segments of one field.
pub const FIELD_BYTES: usize = DATA_SEGMENTS * CODEWORD;
/// The eight symbol levels, indexed by the mapper's `Z2 Z1 Z0`.
pub const LEVELS: [f32; 8] = [-7.0, -5.0, -3.0, -1.0, 1.0, 3.0, 5.0, 7.0];
