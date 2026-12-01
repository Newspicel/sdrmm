use super::{
    demod::PHASING,
    message::{self, CHECKED_SYMBOLS, Check, DscMessage, Format},
    symbol::{ERASURE, LEADING_DX_PHASING, RX_DELAY, SYMBOL_BITS, decode_symbol, zero_count},
};

const CHAR_PAIR_BITS: usize = 2 * SYMBOL_BITS;
const FIRST_RX_PHASING: u8 = 111;
const RX_PHASING: usize = LEADING_DX_PHASING + RX_DELAY;
const MAX_FILL_DISTANCE: u32 = 1;

/// The symbols a call's check reads, and whether each one's two copies leave no doubt.
pub struct Recovered {
    pub symbols: [i32; CHECKED_SYMBOLS],
    pub certain: [bool; CHECKED_SYMBOLS],
    /// How many of them the bits reach.
    len: usize,
    /// How many symbols the bits hold from the call's start on.
    total: usize,
}

impl Recovered {
    fn read(&self) -> &[i32] {
        &self.symbols[..self.len]
    }
}

/// One symbol set to the value its check or its second copy gives.
type Mend = (usize, i32);

/// A call found in the bits and not built yet: what its check says, how many symbols follow
/// its start, and the symbol mended to pass.
#[derive(Clone, Copy)]
pub struct Call {
    pub check: Check,
    symbols: usize,
    mend: Option<Mend>,
}

pub struct Received<'a> {
    pub hard: &'a [u8],
    pub soft: &'a [f32],
}

impl Received<'_> {
    fn chars(&self, start: usize) -> usize {
        self.hard.len().saturating_sub(start) / SYMBOL_BITS
    }

    fn hard_char(&self, start: usize, index: usize) -> Option<&[u8; SYMBOL_BITS]> {
        self.hard
            .get(start + index * SYMBOL_BITS..)
            .and_then(<[u8]>::first_chunk::<SYMBOL_BITS>)
    }

    fn soft_char(&self, start: usize, index: usize) -> Option<&[f32; SYMBOL_BITS]> {
        self.soft
            .get(start + index * SYMBOL_BITS..)
            .and_then(<[f32]>::first_chunk::<SYMBOL_BITS>)
    }

    fn valid_char(&self, start: usize, index: usize) -> Option<u8> {
        match self.hard_char(start, index).map(decode_symbol) {
            Some((value, true)) => Some(value),
            _ => None,
        }
    }

    fn combined(&self, start: usize, dx: usize, rx: usize) -> Option<[u8; SYMBOL_BITS]> {
        let dx = self.soft_char(start, dx)?;
        let rx = self.soft_char(start, rx)?;
        Some(std::array::from_fn(|bit| {
            u8::from(dx[bit] + rx[bit] >= 0.0)
        }))
    }

    fn data_symbol(&self, start: usize, data: usize) -> (i32, bool) {
        let dx = 2 * (LEADING_DX_PHASING + data);
        let rx = 2 * (RX_PHASING + data) + 1;
        match (self.valid_char(start, dx), self.valid_char(start, rx)) {
            (Some(dx), Some(rx)) => (i32::from(dx), dx == rx),
            (Some(value), None) | (None, Some(value)) => (i32::from(value), true),
            (None, None) => match self.combined(start, dx, rx).as_ref().map(decode_symbol) {
                Some((value, true)) => (i32::from(value), false),
                _ => (ERASURE, false),
            },
        }
    }

    fn data_symbols(&self, start: usize) -> usize {
        self.chars(start)
            .div_ceil(2)
            .saturating_sub(LEADING_DX_PHASING)
    }

    pub fn head(&self, start: usize) -> Recovered {
        let total = self.data_symbols(start);
        let mut recovered = Recovered {
            symbols: [ERASURE; CHECKED_SYMBOLS],
            certain: [false; CHECKED_SYMBOLS],
            len: total.min(CHECKED_SYMBOLS),
            total,
        };
        for data in 0..recovered.len {
            (recovered.symbols[data], recovered.certain[data]) = self.data_symbol(start, data);
        }
        recovered
    }

    /// The call `call` found at `start`, built with every symbol the bits hold after it.
    pub fn message(&self, start: usize, call: &Call) -> DscMessage {
        let mut symbols: Vec<i32> = (0..self.data_symbols(start))
            .map(|data| self.data_symbol(start, data).0)
            .collect();
        if let Some((at, value)) = call.mend
            && let Some(symbol) = symbols.get_mut(at)
        {
            *symbol = value;
        }
        message::decode(&symbols)
    }

    pub fn phasing_score(&self, start: usize) -> usize {
        let dx = (0..LEADING_DX_PHASING)
            .filter(|&index| self.valid_char(start, 2 * index) == Some(PHASING))
            .count();
        let rx = (0..RX_PHASING)
            .filter(|&index| {
                self.valid_char(start, 2 * index + 1) == Some(FIRST_RX_PHASING - index as u8)
            })
            .count();
        dx + rx
    }

    fn fill_distance(&self, start: usize, data: usize, value: i32) -> Option<u32> {
        let dx = 2 * (LEADING_DX_PHASING + data);
        let rx = 2 * (RX_PHASING + data) + 1;
        let received = self
            .combined(start, dx, rx)
            .or_else(|| self.hard_char(start, dx).copied())?;
        let encoded = encode_symbol(value as u8);
        Some(
            received
                .iter()
                .zip(&encoded)
                .map(|(a, b)| u32::from(a != b))
                .sum(),
        )
    }
}

pub fn encode_symbol(value: u8) -> [u8; SYMBOL_BITS] {
    let check = zero_count(value);
    std::array::from_fn(|bit| match bit {
        0..7 => (value >> bit) & 1,
        _ => (check >> (9 - bit)) & 1,
    })
}

pub fn ecc_index(format: Format) -> Option<usize> {
    format.eos_index().map(|eos| eos + 1)
}

pub fn frame_bits(call: &Call) -> usize {
    let data = ecc_index(call.check.format).map_or(call.symbols, |ecc| ecc + 1);
    CHAR_PAIR_BITS * (LEADING_DX_PHASING + data)
}

/// The check `symbols` pass once `mend` is made, if they pass it then.
fn mended(symbols: &[i32], mend: Mend) -> Option<(Check, Mend)> {
    let mut repaired = [ERASURE; CHECKED_SYMBOLS];
    let repaired = repaired.get_mut(..symbols.len())?;
    repaired.copy_from_slice(symbols);
    *repaired.get_mut(mend.0)? = mend.1;
    Some((message::check(repaired), mend)).filter(|(check, _)| check.ecc_ok())
}

fn with_format_from_second_copy(symbols: &[i32]) -> Option<(Check, Mend)> {
    let (&first, &second) = (symbols.first()?, symbols.get(1)?);
    if first == second || second == ERASURE {
        return None;
    }
    mended(symbols, (0, second))
}

fn with_single_doubt_resolved(
    received: &Received,
    start: usize,
    recovered: &Recovered,
    format: Format,
) -> Option<(Check, Mend)> {
    let ecc_at = ecc_index(format)?;
    let symbols = recovered.read();
    let ecc = *symbols.get(ecc_at).filter(|&&ecc| ecc != ERASURE)?;
    let mut doubtful =
        (1..ecc_at).filter(|&index| !recovered.certain.get(index).copied().unwrap_or(false));
    let position = doubtful.next()?;
    if doubtful.next().is_some() {
        return None;
    }
    let parity = (1..ecc_at)
        .filter(|&index| index != position)
        .fold(ecc, |parity, index| parity ^ symbols[index])
        & 0x7f;
    if received.fill_distance(start, position, parity)? > MAX_FILL_DISTANCE {
        return None;
    }
    mended(symbols, (position, parity))
}

/// The call the bits read as at `start`, found without building it.
pub fn decode_at(received: &Received, start: usize) -> Call {
    let recovered = received.head(start);
    let call = |check, mend| Call {
        check,
        symbols: recovered.total,
        mend,
    };
    if let Some((check, mend)) = with_format_from_second_copy(recovered.read()) {
        return call(check, Some(mend));
    }
    let plain = message::check(recovered.read());
    if plain.ecc_ok() {
        return call(plain, None);
    }
    match with_single_doubt_resolved(received, start, &recovered, plain.format) {
        Some((check, mend)) => call(check, Some(mend)),
        None => call(plain, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsc::modulate::m493_bits;

    const CALL: &[i32] = &[
        112, 112, 25, 58, 5, 99, 70, 107, 4, 52, 60, 13, 7, 12, 52, 109, 127, 52, 127, 127,
    ];

    fn soft_of(bits: &[u8]) -> Vec<f32> {
        bits.iter()
            .map(|&bit| if bit == 1 { 1.0 } else { -1.0 })
            .collect()
    }

    fn corrupt(bits: &mut [u8], soft: &mut [f32], char_index: usize, bit: usize) {
        let at = char_index * SYMBOL_BITS + bit;
        bits[at] ^= 1;
        soft[at] = if bits[at] == 1 { 0.1 } else { -0.1 };
    }

    #[test]
    fn encode_symbol_inverts_decode() {
        for value in 0..128u8 {
            assert_eq!(decode_symbol(&encode_symbol(value)), (value, true));
        }
    }

    #[test]
    fn phasing_score_counts_both_streams() {
        let bits = m493_bits(CALL);
        let soft = soft_of(&bits);
        let received = Received {
            hard: &bits,
            soft: &soft,
        };
        assert_eq!(received.phasing_score(0), 14);
        assert!(received.phasing_score(CHAR_PAIR_BITS) < 8);
    }

    #[test]
    fn a_lost_symbol_is_rebuilt_from_the_ecc() {
        let mut bits = m493_bits(CALL);
        let mut soft = soft_of(&bits);
        let data = 5;
        let dx = 2 * (LEADING_DX_PHASING + data);
        let rx = 2 * (RX_PHASING + data) + 1;
        corrupt(&mut bits, &mut soft, dx, 3);
        corrupt(&mut bits, &mut soft, rx, 3);
        let received = Received {
            hard: &bits,
            soft: &soft,
        };
        assert_eq!(received.head(0).symbols[data], ERASURE);
        let call = decode_at(&received, 0);
        assert!(call.check.ecc_ok());
        let message = received.message(0, &call);
        assert!(message.ecc_ok());
        assert_eq!(&message.symbols[..CALL.len()], CALL);
    }

    #[test]
    fn soft_combining_recovers_two_damaged_copies() {
        let mut bits = m493_bits(CALL);
        let mut soft = soft_of(&bits);
        let data = 3;
        let dx = 2 * (LEADING_DX_PHASING + data);
        let rx = 2 * (RX_PHASING + data) + 1;
        corrupt(&mut bits, &mut soft, dx, 1);
        corrupt(&mut bits, &mut soft, rx, 6);
        let received = Received {
            hard: &bits,
            soft: &soft,
        };
        let recovered = received.head(0);
        assert_eq!(recovered.symbols[data], CALL[data]);
        assert!(!recovered.certain[data]);
    }

    #[test]
    fn the_second_format_copy_wins_when_the_first_is_wrong() {
        let mut symbols = CALL.to_vec();
        symbols[0] = 116;
        assert_eq!(message::decode(&symbols).format, Format::AllShipsCall);
        let (check, mend) = with_format_from_second_copy(&symbols).expect("repaired");
        assert_eq!(check.format, Format::DistressAlert);
        assert_eq!(mend, (0, 112));
    }

    #[test]
    fn a_call_is_built_with_every_symbol_after_its_start() {
        let mut bits = m493_bits(CALL);
        bits.extend(m493_bits(CALL));
        let soft = soft_of(&bits);
        let received = Received {
            hard: &bits,
            soft: &soft,
        };
        let call = decode_at(&received, 0);
        let message = received.message(0, &call);
        assert!(message.symbols.len() > CHECKED_SYMBOLS);
        assert_eq!(
            frame_bits(&call),
            CHAR_PAIR_BITS * (LEADING_DX_PHASING + 18)
        );
    }

    #[test]
    fn the_check_agrees_with_the_call_it_stands_for() {
        let mut bits = m493_bits(CALL);
        bits.extend(m493_bits(CALL));
        let soft = soft_of(&bits);
        for flipped in (0..bits.len()).step_by(7) {
            let mut bits = bits.clone();
            let mut soft = soft.clone();
            bits[flipped] ^= 1;
            soft[flipped] = -soft[flipped];
            let received = Received {
                hard: &bits,
                soft: &soft,
            };
            for start in [0, CHAR_PAIR_BITS] {
                let call = decode_at(&received, start);
                let message = received.message(start, &call);
                assert_eq!(call.check, message::check(&message.symbols));
                assert_eq!(call.check.ecc_ok(), message.ecc_ok());
            }
        }
    }
}
