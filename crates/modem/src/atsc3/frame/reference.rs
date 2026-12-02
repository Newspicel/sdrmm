/// The pilot reference sequence `r_k` (A/322 8.1.2): `1 + x^9 + x^10 + x^12 + x^13` loaded
/// with 0000 0000 1101 1 at the start of every symbol and read once per relative carrier.
#[derive(Clone, Debug)]
pub struct ReferenceSequence {
    register: u16,
}

impl ReferenceSequence {
    /// Cells `x1..x13` in bits 0 to 12: `x9`, `x10`, `x12` and `x13` start set.
    const SEED: u16 = 0x1B00;

    #[must_use]
    pub const fn new() -> Self {
        Self {
            register: Self::SEED,
        }
    }
}

impl Default for ReferenceSequence {
    fn default() -> Self {
        Self::new()
    }
}

impl Iterator for ReferenceSequence {
    type Item = bool;

    fn next(&mut self) -> Option<bool> {
        let out = self.register >> 12 & 1;
        let feedback = (self.register >> 8 ^ self.register >> 9 ^ self.register >> 11 ^ out) & 1;
        self.register = (self.register << 1 | feedback) & 0x1FFF;
        Some(out == 1)
    }
}
