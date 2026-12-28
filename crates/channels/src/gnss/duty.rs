//! When the sky search may rest: satellites rise over minutes, a sweep takes under a second.

/// The rest between sweeps once a fix holds.
const FIXED_REST_MS: u32 = 5_000;
/// Sweeps in a row that find nothing at all before the search first rests.
const EMPTY_SWEEPS: u32 = 5;
const FIRST_REST_MS: u32 = 1_000;
const LONGEST_REST_MS: u32 = 4_000;

/// Runs the search without pause until a fix holds or the sky stays empty.
#[derive(Debug, Default)]
pub(super) struct Duty {
    rest_ms: u32,
    empty: u32,
}

impl Duty {
    /// Counts one millisecond; true when the search may use it.
    pub fn due(&mut self) -> bool {
        let due = self.rest_ms == 0;
        self.rest_ms = self.rest_ms.saturating_sub(1);
        due
    }

    /// A sweep of every satellite ended.
    pub fn swept(&mut self, fixed: bool, none_tracked: bool) {
        self.empty = if none_tracked {
            self.empty.saturating_add(1)
        } else {
            0
        };
        self.rest_ms = if fixed {
            FIXED_REST_MS
        } else if let Some(more) = self.empty.checked_sub(EMPTY_SWEEPS) {
            (FIRST_REST_MS << more.min(8)).min(LONGEST_REST_MS)
        } else {
            0
        };
    }

    /// A satellite came or went: search on at once.
    pub fn wake(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rest(duty: &mut Duty) -> u32 {
        (0..1_000_000).take_while(|_| !duty.due()).count() as u32
    }

    #[test]
    fn an_empty_sky_is_swept_five_times_and_then_ever_less() {
        let mut duty = Duty::default();
        let rests: Vec<u32> = (0..9)
            .map(|_| {
                duty.swept(false, true);
                rest(&mut duty)
            })
            .collect();
        assert_eq!(rests, [0, 0, 0, 0, 1_000, 2_000, 4_000, 4_000, 4_000]);
        duty.wake();
        duty.swept(false, true);
        assert_eq!(rest(&mut duty), 0);
    }

    #[test]
    fn too_few_satellites_for_a_fix_keep_the_search_going() {
        let mut duty = Duty::default();
        for _ in 0..50 {
            duty.swept(false, false);
            assert_eq!(rest(&mut duty), 0);
        }
        duty.swept(true, false);
        assert_eq!(rest(&mut duty), FIXED_REST_MS);
        duty.swept(true, false);
        duty.wake();
        assert_eq!(rest(&mut duty), 0);
    }
}
