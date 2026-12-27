/// The classic waterfall ramp the web app shows: deep blue through white, yellow and red.
const STOPS: [[f32; 3]; 15] = [
    [0.0, 0.0, 0.125_49],
    [0.0, 0.0, 0.188_24],
    [0.0, 0.0, 0.313_73],
    [0.0, 0.0, 0.568_63],
    [0.117_65, 0.564_71, 1.0],
    [1.0, 1.0, 1.0],
    [1.0, 1.0, 0.0],
    [0.996_08, 0.427_45, 0.086_27],
    [0.996_08, 0.427_45, 0.086_27],
    [1.0, 0.0, 0.0],
    [1.0, 0.0, 0.0],
    [0.776_47, 0.0, 0.0],
    [0.623_53, 0.0, 0.0],
    [0.458_82, 0.0, 0.0],
    [0.290_2, 0.0, 0.0],
];

pub const SIZE: usize = 256;

/// The ramp as RGBA, one entry per level.
pub struct Palette {
    lut: [[u8; 4]; SIZE],
}

impl Default for Palette {
    fn default() -> Self {
        Self {
            lut: std::array::from_fn(|index| {
                let [r, g, b] = sample(index as f32 / (SIZE - 1) as f32).map(to_byte);
                [r, g, b, u8::MAX]
            }),
        }
    }
}

impl Palette {
    /// The colour of `db` between `floor` and `ceiling`.
    #[must_use]
    pub fn color(&self, db: f32, floor: f32, ceiling: f32) -> [u8; 4] {
        self.lut[level(db, floor, ceiling)]
    }
}

/// Where `db` falls between `floor` and `ceiling`, as a palette index.
#[must_use]
pub fn level(db: f32, floor: f32, ceiling: f32) -> usize {
    let span = (ceiling - floor).max(1.0);
    let t = ((db - floor) / span).clamp(0.0, 1.0);
    if t.is_nan() {
        return 0;
    }
    (t * (SIZE - 1) as f32).round() as usize
}

fn sample(t: f32) -> [f32; 3] {
    let last = STOPS.len() - 1;
    let scaled = t.clamp(0.0, 1.0) * last as f32;
    let index = (scaled.floor() as usize).min(last - 1);
    let fraction = scaled - index as f32;
    let (low, high) = (STOPS[index], STOPS[index + 1]);
    std::array::from_fn(|channel| (high[channel] - low[channel]).mul_add(fraction, low[channel]))
}

fn to_byte(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * f32::from(u8::MAX)).round() as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ends_match_the_web_ramp() {
        let palette = Palette::default();
        assert_eq!(palette.color(-200.0, -120.0, -20.0), [0, 0, 32, 255]);
        assert_eq!(palette.color(0.0, -120.0, -20.0), [74, 0, 0, 255]);
    }

    #[test]
    fn nan_is_the_floor() {
        assert_eq!(level(f32::NAN, -120.0, -20.0), 0);
    }
}
