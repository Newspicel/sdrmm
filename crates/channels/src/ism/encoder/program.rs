//! A pulse train as the encoder keys it: one row of preamble, sync, body and trailer, repeated
//! with a gap, streamed one mark at a time.

use sdrmm_modem::{
    de_bruijn::{DeBruijn, DeBruijnError},
    keying::{LineCode, LineTiming, Mark},
};
use serde::{Deserialize, Serialize};

use crate::ism::IsmCoding;

/// The symbols a de Bruijn sequence is drawn from, and the bits each is keyed as.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Alphabet {
    #[default]
    Binary,
    /// PT2262 style: 0 as `00`, 1 as `11`, floating as `01`.
    Tristate,
    Quaternary,
}

impl Alphabet {
    pub(super) const fn size(self) -> u8 {
        match self {
            Self::Binary => 2,
            Self::Tristate => 3,
            Self::Quaternary => 4,
        }
    }

    /// The bits of `symbol`, first sent first, and how many there are.
    const fn bits(self, symbol: u8) -> ([bool; 2], usize) {
        match self {
            Self::Binary => ([symbol == 1, false], 1),
            Self::Tristate => match symbol {
                0 => ([false, false], 2),
                1 => ([true, true], 2),
                _ => ([false, true], 2),
            },
            Self::Quaternary => ([symbol & 2 != 0, symbol & 1 != 0], 2),
        }
    }
}

/// What one row carries.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Body {
    /// `bits` bits of `bytes`, first bit in the top of the first byte.
    Code { bytes: Vec<u8>, bits: u32 },
    /// Pulse and gap lengths in microseconds, alternating, a pulse first.
    Timings(Vec<u32>),
    /// Every word of `order` symbols once.
    DeBruijn { alphabet: Alphabet, order: u32 },
}

/// A checked pulse train, as compose hands it to the modulator.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct PulseProgram {
    pub(super) body: Body,
    pub(super) coding: IsmCoding,
    pub(super) timing: (u32, u32, u32),
    pub(super) preamble: u32,
    /// A pulse and a gap before each row's body.
    pub(super) sync: Option<(u32, u32)>,
    pub(super) gap_us: u32,
    pub(super) repeats: u32,
}

/// The line code the ISM decoder slices `coding` with.
pub(super) const fn line_code(coding: IsmCoding) -> LineCode {
    match coding {
        IsmCoding::Pwm => LineCode::Pwm,
        IsmCoding::Ppm => LineCode::Ppm,
        IsmCoding::Pcm => LineCode::Nrz,
        IsmCoding::Manchester => LineCode::Manchester,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Preamble(u32),
    Sync,
    Body,
    Trailer,
    Gap,
    Done,
}

enum Next {
    Mark(Mark),
    Bit(bool),
    End,
}

/// Plays a [`PulseProgram`] out as marks, holding at most one bit's worth at a time.
pub(super) struct Player {
    program: PulseProgram,
    line: LineCode,
    timing: LineTiming,
    stage: Stage,
    row: u32,
    cursor: usize,
    held: [Mark; 2],
    held_len: usize,
    held_at: usize,
    sequence: Option<DeBruijn>,
    symbol: ([bool; 2], usize),
    symbol_at: usize,
}

impl Player {
    pub(super) fn new(program: PulseProgram) -> Result<Self, DeBruijnError> {
        let (short_us, long_us, pulse_us) = program.timing;
        let mut player = Self {
            line: line_code(program.coding),
            timing: LineTiming {
                short_us,
                long_us,
                pulse_us,
            },
            program,
            stage: Stage::Preamble(0),
            row: 0,
            cursor: 0,
            held: [Mark::off(0); 2],
            held_len: 0,
            held_at: 0,
            sequence: None,
            symbol: ([false; 2], 0),
            symbol_at: 0,
        };
        player.start_body()?;
        Ok(player)
    }

    pub(super) fn done(&self) -> bool {
        self.stage == Stage::Done && self.held_at == self.held_len
    }

    fn start_body(&mut self) -> Result<(), DeBruijnError> {
        self.cursor = 0;
        self.symbol = ([false; 2], 0);
        self.symbol_at = 0;
        if let Body::DeBruijn { alphabet, order } = self.program.body {
            self.sequence = Some(DeBruijn::new(alphabet.size(), order as usize)?.linear());
        }
        Ok(())
    }

    fn hold(&mut self, marks: &[Mark]) {
        self.held[..marks.len()].copy_from_slice(marks);
        self.held_len = marks.len();
        self.held_at = 0;
    }

    /// The next mark of the train, `None` once every row is out.
    pub(super) fn next_mark(&mut self) -> Option<Mark> {
        loop {
            if self.held_at < self.held_len {
                self.held_at += 1;
                return Some(self.held[self.held_at - 1]);
            }
            self.held_len = 0;
            self.held_at = 0;
            self.step()?;
        }
    }

    fn step(&mut self) -> Option<()> {
        let short = self.timing.short_us;
        match self.stage {
            Stage::Preamble(sent) if sent < self.program.preamble => {
                self.hold(&[Mark::on(short), Mark::off(short)]);
                self.stage = Stage::Preamble(sent + 1);
            }
            Stage::Preamble(_) => self.stage = Stage::Sync,
            Stage::Sync => {
                if let Some((pulse, gap)) = self.program.sync {
                    self.hold(&[Mark::on(pulse), Mark::off(gap)]);
                }
                self.stage = Stage::Body;
            }
            Stage::Body => self.body(),
            Stage::Trailer => {
                let timings = matches!(self.program.body, Body::Timings(_));
                if let Some(trailer) = self.line.trailer(self.timing).filter(|_| !timings) {
                    self.hold(&[trailer]);
                }
                self.stage = Stage::Gap;
            }
            Stage::Gap => self.gap(),
            Stage::Done => return None,
        }
        Some(())
    }

    fn body(&mut self) {
        match self.next_in_body() {
            Next::Mark(mark) => self.hold(&[mark]),
            Next::Bit(bit) => {
                let marks = self.line.marks(bit, self.timing);
                self.hold(marks.as_slice());
            }
            Next::End => self.stage = Stage::Trailer,
        }
    }

    fn next_in_body(&mut self) -> Next {
        let at = self.cursor;
        match &self.program.body {
            Body::Timings(list) => list.get(at).map_or(Next::End, |&us| {
                self.cursor += 1;
                Next::Mark(Mark {
                    on: at.is_multiple_of(2),
                    us,
                })
            }),
            Body::Code { bytes, bits } => {
                if at >= *bits as usize {
                    return Next::End;
                }
                self.cursor += 1;
                Next::Bit(bytes[at / 8] & (0x80 >> (at % 8)) != 0)
            }
            Body::DeBruijn { alphabet, .. } => {
                let alphabet = *alphabet;
                self.sequence_bit(alphabet).map_or(Next::End, Next::Bit)
            }
        }
    }

    fn sequence_bit(&mut self, alphabet: Alphabet) -> Option<bool> {
        if self.symbol_at == self.symbol.1 {
            let symbol = self.sequence.as_mut()?.next()?;
            self.symbol = alphabet.bits(symbol);
            self.symbol_at = 0;
        }
        self.symbol_at += 1;
        Some(self.symbol.0[self.symbol_at - 1])
    }

    fn gap(&mut self) {
        self.row += 1;
        if self.row >= self.program.repeats {
            self.stage = Stage::Done;
            return;
        }
        self.hold(&[Mark::off(self.program.gap_us)]);
        self.stage = Stage::Preamble(0);
        if self.start_body().is_err() {
            self.stage = Stage::Done;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program(body: Body, coding: IsmCoding) -> PulseProgram {
        PulseProgram {
            body,
            coding,
            timing: (100, 300, 200),
            preamble: 0,
            sync: None,
            gap_us: 5_000,
            repeats: 1,
        }
    }

    fn marks(program: PulseProgram) -> Vec<Mark> {
        let mut player = Player::new(program).unwrap();
        std::iter::from_fn(|| player.next_mark()).collect()
    }

    #[test]
    fn rows_carry_preamble_sync_and_body_and_are_parted_by_the_gap() {
        let played = marks(PulseProgram {
            preamble: 1,
            sync: Some((100, 3_100)),
            repeats: 2,
            ..program(
                Body::Code {
                    bytes: vec![0x80],
                    bits: 2,
                },
                IsmCoding::Pwm,
            )
        });
        let row = [
            Mark::on(100),
            Mark::off(100),
            Mark::on(100),
            Mark::off(3_100),
            Mark::on(100),
            Mark::off(300),
            Mark::on(300),
            Mark::off(100),
        ];
        let mut expected = row.to_vec();
        expected.push(Mark::off(5_000));
        expected.extend(row);
        assert_eq!(played, expected);
    }

    #[test]
    fn timings_replay_as_given() {
        let played = marks(program(
            Body::Timings(vec![400, 800, 1_200]),
            IsmCoding::Ppm,
        ));
        assert_eq!(played, [Mark::on(400), Mark::off(800), Mark::on(1_200)]);
    }

    #[test]
    fn a_tristate_sequence_keys_two_bits_per_symbol() {
        let played = marks(program(
            Body::DeBruijn {
                alphabet: Alphabet::Tristate,
                order: 1,
            },
            IsmCoding::Pcm,
        ));
        let bits: Vec<bool> = played.iter().map(|mark| mark.on).collect();
        assert_eq!(bits, [false, false, true, true, false, true]);
    }

    #[test]
    fn a_player_streams_without_allocating() {
        let mut player = Player::new(program(
            Body::DeBruijn {
                alphabet: Alphabet::Binary,
                order: 12,
            },
            IsmCoding::Pwm,
        ))
        .unwrap();
        let mut count = 0;
        sdrmm_test_support::assert_no_alloc("pulse player", || {
            while player.next_mark().is_some() {
                count += 1;
            }
        });
        assert_eq!(count, 2 * ((1 << 12) + 11));
        assert!(player.done());
    }
}
