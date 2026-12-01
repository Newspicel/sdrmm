use sdrmm_decoder::{ChannelOutputs, VideoPicture};

/// The level a picture is painted over with before it goes back.
const PAINT: u8 = 0xA5;

/// A viewer of a live view who hands every picture back painted over, as the engine hands back
/// one its viewers let go of. A line the next redraw leaves painted is one it did not draw, so
/// the lines drawn count what the live view costs.
#[derive(Debug, Default)]
pub struct Viewer {
    /// Pictures shown.
    pub redraws: usize,
    /// Lines those pictures showed.
    pub shown: usize,
    /// Lines the redraws drew.
    pub drawn: usize,
    /// Lines of those drawn that came black.
    pub black: usize,
}

impl Viewer {
    /// Takes the live pictures `out` holds, counts what was drawn on them and hands them back.
    pub fn watch(&mut self, out: &mut ChannelOutputs) {
        let pictures: Vec<VideoPicture> = out.drain_video().collect();
        for mut picture in pictures {
            self.count(&picture);
            picture.luma.fill(PAINT);
            picture.rgb.fill(PAINT);
            out.recycle(picture);
        }
    }

    fn count(&mut self, picture: &VideoPicture) {
        let width = usize::from(picture.width).max(1);
        self.redraws += 1;
        self.shown += usize::from(picture.height);
        for (luma, rgb) in picture
            .luma
            .chunks(width)
            .zip(picture.rgb.chunks(3 * width))
        {
            let all = |level: u8| luma.iter().chain(rgb).all(|&pixel| pixel == level);
            if !all(PAINT) {
                self.drawn += 1;
                self.black += usize::from(all(0));
            }
        }
    }
}
