use sdrmm_dsp::crc16_msb;

use super::frame::{
    HDR_POLY, LCW2_POLY, LCW3_POLY, bch_repair, bch_repair_soft, bits_to_u8, bits_to_u32,
    de_interleave2, lcw_bits,
};

pub const ACCH_BCH_POLY: u32 = 3545;
const CCITT_POLY: u16 = 0x1021;
const CCITT_INIT: u16 = 0xFFFF;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lcw {
    pub frame_type: u8,
    pub control: u32,
    pub payload: u32,
    pub corrected: u32,
}

pub fn decode_lcw(bits: &[u8]) -> Option<Lcw> {
    if bits.len() < 46 {
        return None;
    }
    let mut lcw = lcw_bits(bits);
    let (header, rest) = lcw.split_at_mut(7);
    let (control, payload) = rest.split_at_mut(13);
    let header_errors = bch_repair(HDR_POLY, header)?;
    let (control_errors, control) = repair_control(control)?;
    let payload_errors = bch_repair(LCW3_POLY, payload)?;
    Some(Lcw {
        frame_type: bits_to_u8(&header[..3]),
        control: bits_to_u32(&control[..6]),
        payload: bits_to_u32(&payload[..21]),
        corrected: header_errors + control_errors + payload_errors,
    })
}

fn repair_control(received: &[u8]) -> Option<(u32, [u8; 14])> {
    let completed = |missing: u8| {
        let mut block = [missing; 14];
        for (slot, &bit) in block.iter_mut().zip(received) {
            *slot = bit;
        }
        let errors = bch_repair(LCW2_POLY, &mut block);
        (errors, block)
    };
    let (zero_errors, zero) = completed(0);
    let (one_errors, one) = completed(1);
    match (zero_errors, one_errors) {
        (Some(a), Some(b)) if b < a => Some((b, one)),
        (Some(a), _) => Some((a, zero)),
        (None, Some(b)) => Some((b, one)),
        (None, None) => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaFrame {
    pub continuation: bool,
    pub ctr: u8,
    pub len: u8,
    pub data: [u8; 20],
    pub crc_ok: bool,
    pub bch_corrected: u32,
}

const DA_BLOCKS: usize = 10;
const DA_BITS: usize = 20 * DA_BLOCKS;
/// The bits a data frame's CRC covers, the CRC included.
const CRC_SPAN: usize = DA_BITS - 4;
/// The zero bits the CRC reads between a data frame's header and its payload.
const CRC_GAP: [u8; 12] = [0; 12];

pub fn da_blocks<T: Copy + Default>(data: &[T]) -> [[T; 31]; DA_BLOCKS] {
    let mut blocks = [[T::default(); 31]; DA_BLOCKS];
    for (group, chunk) in data[..248].as_chunks::<124>().0.iter().enumerate() {
        let halves: [[T; 62]; 2] = de_interleave2(chunk);
        let quarters = halves.as_flattened().as_chunks::<31>().0;
        for (slot, index) in [3, 1, 2, 0].into_iter().enumerate() {
            blocks[4 * group + slot] = quarters[index];
        }
    }
    let [first, second]: [[T; 32]; 2] = de_interleave2(&data[248..312]);
    blocks[8].copy_from_slice(&second[1..]);
    blocks[9].copy_from_slice(&first[1..]);
    blocks
}

pub fn decode_da(data: &[u8]) -> Option<DaFrame> {
    if data.len() < 312 {
        return None;
    }
    let mut bits = [0u8; DA_BITS];
    let mut fixed = 0u32;
    for (mut block, slot) in da_blocks(data)
        .into_iter()
        .zip(bits.as_chunks_mut::<20>().0)
    {
        if bch_repair(ACCH_BCH_POLY, &mut block)? > 0 {
            fixed += 1;
        }
        slot.copy_from_slice(&block[..20]);
    }
    da_frame(&bits, fixed)
}

pub fn decode_da_soft(data: &[u8], reliability: &[f32]) -> Option<DaFrame> {
    if data.len() < 312 || reliability.len() < 312 {
        return None;
    }
    let mut bits = [0u8; DA_BITS];
    let mut fixed = 0u32;
    let blocks = da_blocks(data).into_iter().zip(da_blocks(reliability));
    for ((block, weights), slot) in blocks.zip(bits.as_chunks_mut::<20>().0) {
        let codeword = bch_repair_soft(ACCH_BCH_POLY, &block, &weights)?;
        if codeword != block {
            fixed += 1;
        }
        slot.copy_from_slice(&codeword[..20]);
    }
    da_frame(&bits, fixed).filter(|frame| frame.crc_ok)
}

pub fn da_frame(bits: &[u8], fixed: u32) -> Option<DaFrame> {
    if bits_to_u32(&bits[17..20]) != 0 || bits_to_u32(&bits[196..200]) != 0 {
        return None;
    }
    let len = bits_to_u8(&bits[11..16]);
    let mut data = [0u8; 20];
    for (byte, chunk) in data.iter_mut().zip(bits[20..180].as_chunks::<8>().0.iter()) {
        *byte = bits_to_u8(chunk);
    }
    Some(DaFrame {
        continuation: bits[3] == 1,
        ctr: bits_to_u8(&bits[5..8]),
        len,
        data,
        crc_ok: len > 0 && da_crc(bits, CRC_SPAN) == 0,
        bch_corrected: fixed,
    })
}

/// The CRC over the first `end` bits of a data frame, at most the [`CRC_SPAN`] one carries.
pub fn da_crc(bits: &[u8], end: usize) -> u16 {
    let stream = bits[..20].iter().chain(&CRC_GAP).chain(&bits[20..end]);
    let mut bytes = [0u8; (CRC_GAP.len() + CRC_SPAN) / 8];
    let mut count = 0;
    for (&bit, index) in stream.zip(0..8 * bytes.len()) {
        bytes[index / 8] = (bytes[index / 8] << 1) | bit;
        count = index + 1;
    }
    crc16_msb(CCITT_POLY, CCITT_INIT, &bytes[..count / 8])
}
