//! Line codes that key bits as pulses and gaps on an OOK or 2-FSK link, named as `rtl_433`
//! names them, so a receiver that slices a train the `rtl_433` way reads back what was keyed.

/// One stretch of a keyed train: the carrier (or the mark tone) on, or off (the space tone),
/// for `us` microseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mark {
    pub on: bool,
    pub us: u32,
}

impl Mark {
    #[must_use]
    pub const fn on(us: u32) -> Self {
        Self { on: true, us }
    }

    #[must_use]
    pub const fn off(us: u32) -> Self {
        Self { on: false, us }
    }
}

/// How a bit becomes pulses and gaps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineCode {
    /// A short pulse and a long gap for a one, a long pulse and a short gap for a zero.
    Pwm,
    /// A fixed pulse, then a short gap for a zero or a long gap for a one.
    Ppm,
    /// One unit on for a one, off for a zero.
    Nrz,
    /// A unit on then off for a one, off then on for a zero.
    Manchester,
}

/// The lengths a line code keys with: `short_us` is the unit, or half a Manchester bit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineTiming {
    pub short_us: u32,
    pub long_us: u32,
    /// The pulse every PPM bit starts with.
    pub pulse_us: u32,
}

/// The one or two marks one bit is keyed as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Marks {
    marks: [Mark; 2],
    len: usize,
}

impl Marks {
    const fn one(mark: Mark) -> Self {
        Self {
            marks: [mark, mark],
            len: 1,
        }
    }

    const fn two(first: Mark, second: Mark) -> Self {
        Self {
            marks: [first, second],
            len: 2,
        }
    }

    #[must_use]
    pub fn as_slice(&self) -> &[Mark] {
        &self.marks[..self.len]
    }
}

impl LineCode {
    /// The marks that key `bit`.
    #[must_use]
    pub const fn marks(self, bit: bool, timing: LineTiming) -> Marks {
        let LineTiming {
            short_us,
            long_us,
            pulse_us,
        } = timing;
        match (self, bit) {
            (Self::Pwm, true) => Marks::two(Mark::on(short_us), Mark::off(long_us)),
            (Self::Pwm, false) => Marks::two(Mark::on(long_us), Mark::off(short_us)),
            (Self::Ppm, true) => Marks::two(Mark::on(pulse_us), Mark::off(long_us)),
            (Self::Ppm, false) => Marks::two(Mark::on(pulse_us), Mark::off(short_us)),
            (Self::Nrz, bit) => Marks::one(Mark {
                on: bit,
                us: short_us,
            }),
            (Self::Manchester, true) => Marks::two(Mark::on(short_us), Mark::off(short_us)),
            (Self::Manchester, false) => Marks::two(Mark::off(short_us), Mark::on(short_us)),
        }
    }

    /// What closes a row: PPM carries its last bit in a gap, so a pulse must bound it.
    #[must_use]
    pub const fn trailer(self, timing: LineTiming) -> Option<Mark> {
        match self {
            Self::Ppm => Some(Mark::on(timing.pulse_us)),
            Self::Pwm | Self::Nrz | Self::Manchester => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TIMING: LineTiming = LineTiming {
        short_us: 300,
        long_us: 900,
        pulse_us: 500,
    };

    fn keyed(code: LineCode, bits: &[bool]) -> Vec<Mark> {
        bits.iter()
            .flat_map(|&bit| code.marks(bit, TIMING).as_slice().to_vec())
            .chain(code.trailer(TIMING))
            .collect()
    }

    #[test]
    fn pwm_keeps_one_period_and_reads_a_short_pulse_as_a_one() {
        let marks = keyed(LineCode::Pwm, &[true, false]);
        assert_eq!(
            marks,
            [Mark::on(300), Mark::off(900), Mark::on(900), Mark::off(300)]
        );
    }

    #[test]
    fn ppm_closes_its_last_gap_with_a_pulse() {
        let marks = keyed(LineCode::Ppm, &[false, true]);
        assert_eq!(
            marks,
            [
                Mark::on(500),
                Mark::off(300),
                Mark::on(500),
                Mark::off(900),
                Mark::on(500)
            ]
        );
    }

    #[test]
    fn nrz_and_manchester_key_in_units_of_the_short_length() {
        assert_eq!(
            keyed(LineCode::Nrz, &[true, false]),
            [Mark::on(300), Mark::off(300)]
        );
        assert_eq!(
            keyed(LineCode::Manchester, &[true, false]),
            [Mark::on(300), Mark::off(300), Mark::off(300), Mark::on(300)]
        );
    }
}
