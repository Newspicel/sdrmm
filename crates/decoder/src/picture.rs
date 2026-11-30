//! Pictures a channel draws: the live view while one is drawn, and the image once it is done.
//! Every picture leaves a decoder through [`ChannelOutputs`], so none is drawn for nobody, and a
//! redraw lands in memory a viewer already let go of.

use std::borrow::Cow;

use crate::ChannelOutputs;

/// Pictures a channel keeps to draw the live view into, handed back once no viewer holds them.
const SPARES: usize = 4;
const QUEUED: usize = 2;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VideoPicture {
    pub width: u16,
    pub height: u16,
    pub luma: Vec<u8>,
    pub rgb: Vec<u8>,
}

impl VideoPicture {
    /// A grey picture: each colour channel carries `luma`.
    #[must_use]
    pub fn grey(width: u16, height: u16, luma: &[u8]) -> Self {
        Self::drawn(|picture| picture.draw_grey(width, height, luma))
    }

    /// A new picture as `draw` draws it.
    #[must_use]
    pub fn drawn(draw: impl FnOnce(&mut Self)) -> Self {
        let mut picture = Self::default();
        draw(&mut picture);
        picture
    }

    /// Sizes the picture to `width` by `height` and hands out its planes, black, to draw on.
    pub fn planes(&mut self, width: u16, height: u16) -> (&mut [u8], &mut [[u8; 3]]) {
        let pixels = usize::from(width) * usize::from(height);
        self.width = width;
        self.height = height;
        self.luma.clear();
        self.luma.resize(pixels, 0);
        self.rgb.clear();
        self.rgb.resize(pixels * 3, 0);
        (&mut self.luma, self.rgb.as_chunks_mut::<3>().0)
    }

    /// Redraws it grey: each colour channel carries `luma`.
    pub fn draw_grey(&mut self, width: u16, height: u16, luma: &[u8]) {
        self.width = width;
        self.height = height;
        self.luma.clear();
        self.luma.extend_from_slice(luma);
        self.rgb.clear();
        self.rgb.extend(luma.iter().flat_map(|&value| [value; 3]));
    }

    /// Redraws it as a copy of `luma` and `rgb`.
    pub fn draw_from(&mut self, width: u16, height: u16, luma: &[u8], rgb: &[u8]) {
        self.width = width;
        self.height = height;
        self.luma.clear();
        self.luma.extend_from_slice(luma);
        self.rgb.clear();
        self.rgb.extend_from_slice(rgb);
    }

    /// Makes room for a picture of `pixels`, so drawing one up to that size allocates nothing.
    pub fn hold(&mut self, pixels: usize) {
        reserve(&mut self.luma, pixels);
        reserve(&mut self.rgb, pixels * 3);
    }

    /// The bytes its planes carry.
    #[must_use]
    pub const fn bytes(&self) -> usize {
        self.luma.len() + self.rgb.len()
    }

    fn clear(&mut self) {
        self.width = 0;
        self.height = 0;
        self.luma.clear();
        self.rgb.clear();
    }
}

fn reserve(plane: &mut Vec<u8>, len: usize) {
    if plane.capacity() < len {
        plane.reserve_exact(len - plane.len());
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedImage {
    /// The decoder that drew it.
    pub source: Cow<'static, str>,
    pub mode: String,
    pub complete: bool,
    pub lines: u16,
    pub picture: VideoPicture,
}

/// What a channel drew in one block, and the spare pictures it draws the next into.
pub(crate) struct Pictures {
    video: Vec<VideoPicture>,
    images: Vec<DecodedImage>,
    spares: Vec<VideoPicture>,
    watched: bool,
}

impl Default for Pictures {
    fn default() -> Self {
        Self {
            video: Vec::with_capacity(QUEUED),
            images: Vec::with_capacity(QUEUED),
            spares: Vec::with_capacity(SPARES),
            watched: true,
        }
    }
}

impl Pictures {
    /// Empties the block. Its live pictures become spares, since nobody took them.
    pub(crate) fn reset(&mut self) {
        while let Some(picture) = self.video.pop() {
            self.keep(picture);
        }
        self.images.clear();
    }

    fn keep(&mut self, picture: VideoPicture) {
        if self.spares.len() < SPARES {
            self.spares.push(picture);
        }
    }
}

impl ChannelOutputs {
    /// Whether a live picture now reaches anyone. Unwatched, nothing is drawn for the live
    /// view; finished pictures still go out as images.
    #[must_use]
    pub const fn video_wanted(&self) -> bool {
        self.pictures.watched
    }

    pub const fn set_video_wanted(&mut self, wanted: bool) {
        self.pictures.watched = wanted;
    }

    /// A picture to draw the live view on, only while someone watches. It comes empty, in
    /// memory a viewer let go of where there is some.
    pub fn show(&mut self) -> Option<&mut VideoPicture> {
        if !self.pictures.watched {
            return None;
        }
        let mut picture = self.pictures.spares.pop().unwrap_or_default();
        picture.clear();
        self.pictures.video.push(picture);
        self.pictures.video.last_mut()
    }

    /// A frame of live video a source made whole; dropped while nobody watches.
    pub fn frame(&mut self, picture: VideoPicture) {
        if self.pictures.watched {
            self.pictures.video.push(picture);
        }
    }

    /// A finished picture. It always goes out as an image, and to the live view as well while
    /// someone watches.
    pub fn publish(&mut self, image: DecodedImage) {
        self.pictures.images.push(image);
    }

    /// Hands `show` every picture this block shows on the live view: its live pictures, then,
    /// while someone watches, a copy of each picture it finished.
    pub fn drain_live(&mut self, mut show: impl FnMut(VideoPicture)) {
        for picture in self.pictures.video.drain(..) {
            show(picture);
        }
        if self.pictures.watched {
            for image in &self.pictures.images {
                show(image.picture.clone());
            }
        }
    }

    /// The live pictures of this block.
    #[must_use]
    pub fn video(&self) -> &[VideoPicture] {
        &self.pictures.video
    }

    /// The pictures this block finished.
    #[must_use]
    pub fn images(&self) -> &[DecodedImage] {
        &self.pictures.images
    }

    pub fn drain_video(&mut self) -> std::vec::Drain<'_, VideoPicture> {
        self.pictures.video.drain(..)
    }

    pub fn drain_images(&mut self) -> std::vec::Drain<'_, DecodedImage> {
        self.pictures.images.drain(..)
    }

    /// Takes back a live picture every viewer let go of, to draw a later one into.
    pub fn recycle(&mut self, picture: VideoPicture) {
        self.pictures.keep(picture);
    }

    /// Hands this block's outputs over for `next`, the empty outputs the block after fills,
    /// keeping the spare pictures with the channel and taking those handed back in `next`.
    pub fn hand_over(&mut self, next: &mut Self) {
        std::mem::swap(self, next);
        std::mem::swap(&mut self.pictures.spares, &mut next.pictures.spares);
        while self.pictures.spares.len() < SPARES
            && let Some(picture) = next.pictures.spares.pop()
        {
            self.pictures.spares.push(picture);
        }
    }
}

/// When a picture being drawn is due a redraw of the live view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pacing {
    /// Each time it grew by this many lines.
    Lines(usize),
    /// Each time it grew by a `share`-th of itself and by at least `min` lines, so what the
    /// redraws copy over a whole picture stays in proportion to it.
    Share { min: usize, share: usize },
    /// Each time it grew, at most once every this many input samples.
    Spaced(u64),
}

/// How far a picture got: its lines, and the input sample it got there at.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    lines: usize,
    at: u64,
}

impl Progress {
    #[must_use]
    pub const fn at(lines: usize, samples: u64) -> Self {
        Self { lines, at: samples }
    }
}

impl From<usize> for Progress {
    fn from(lines: usize) -> Self {
        Self { lines, at: 0 }
    }
}

/// The live view of a picture being drawn: redrawn at its pacing, only while someone watches.
#[derive(Clone, Debug)]
pub struct PictureFeed {
    pacing: Pacing,
    most: usize,
    shown: Progress,
}

impl PictureFeed {
    #[must_use]
    pub const fn new(pacing: Pacing) -> Self {
        Self {
            pacing,
            most: 0,
            shown: Progress { lines: 0, at: 0 },
        }
    }

    /// Holds room for pictures of up to `pixels`, so one that grows as it is drawn never
    /// allocates on a redraw.
    #[must_use]
    pub const fn holding(self, pixels: usize) -> Self {
        Self {
            most: pixels,
            ..self
        }
    }

    /// A new picture begins, or the one being drawn changed: the next redraw is due at once.
    pub const fn restart(&mut self) {
        self.shown.lines = 0;
    }

    /// The picture to redraw the live view on, once `progress` makes it due and while someone
    /// watches. It comes empty, with the room the feed holds.
    pub fn redraw<'o>(
        &mut self,
        out: &'o mut ChannelOutputs,
        progress: impl Into<Progress>,
    ) -> Option<&'o mut VideoPicture> {
        let progress = progress.into();
        if !out.video_wanted() || !self.due(progress) {
            return None;
        }
        self.shown = progress;
        let picture = out.show()?;
        picture.hold(self.most);
        Some(picture)
    }

    fn due(&self, now: Progress) -> bool {
        let grown = now.lines.saturating_sub(self.shown.lines);
        match self.pacing {
            Pacing::Lines(every) => grown >= every.max(1),
            Pacing::Share { min, share } => grown >= min.max(now.lines / share.max(1)).max(1),
            Pacing::Spaced(samples) => grown > 0 && now.at.saturating_sub(self.shown.at) >= samples,
        }
    }
}

#[cfg(test)]
mod tests;
