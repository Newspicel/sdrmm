//! Pictures a channel draws: the live view while one is drawn, and the image once it is done.
//! Every picture leaves a decoder through [`ChannelOutputs`], so none is drawn for nobody, and a
//! redraw lands in memory a viewer already let go of, on the lines it drew there before.

use std::borrow::Cow;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::ChannelOutputs;

/// Pictures a channel keeps to draw the live view into, handed back once no viewer holds them.
const SPARES: usize = 4;
const QUEUED: usize = 2;
/// Numbers the drawings, so a live picture tells whose lines it carries.
static DRAWINGS: AtomicU64 = AtomicU64::new(1);

/// The leading lines a live picture carries of a drawing, as its feed left them settled.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Carried {
    drawing: u64,
    lines: usize,
}

#[derive(Clone, Debug, Default)]
pub struct VideoPicture {
    pub width: u16,
    pub height: u16,
    pub luma: Vec<u8>,
    pub rgb: Vec<u8>,
    carried: Carried,
}

/// Two pictures are equal when they show the same, whatever drawing they came from.
impl PartialEq for VideoPicture {
    fn eq(&self, other: &Self) -> bool {
        self.width == other.width
            && self.height == other.height
            && self.luma == other.luma
            && self.rgb == other.rgb
    }
}

impl Eq for VideoPicture {}

/// The lines of a picture still to draw: its planes from line `first` on.
pub struct Lines<'p> {
    pub first: usize,
    pub luma: &'p mut [u8],
    pub rgb: &'p mut [[u8; 3]],
}

impl VideoPicture {
    /// A picture of `width` by `height` from its planes.
    #[must_use]
    pub const fn new(width: u16, height: u16, luma: Vec<u8>, rgb: Vec<u8>) -> Self {
        Self {
            width,
            height,
            luma,
            rgb,
            carried: Carried {
                drawing: 0,
                lines: 0,
            },
        }
    }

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
        let lines = self.lines_from(width, height, 0);
        (lines.luma, lines.rgb)
    }

    /// Sizes the picture to `width` by `height` and hands out its lines from `from` on, black,
    /// to draw on. Those above stay as drawn, as far as it has them at that width.
    pub fn lines_from(&mut self, width: u16, height: u16, from: usize) -> Lines<'_> {
        let wide = usize::from(width);
        let high = usize::from(height);
        let first = if self.width == width {
            from.min(usize::from(self.height)).min(high)
        } else {
            0
        };
        let kept = first * wide;
        self.width = width;
        self.height = height;
        blacken_from(&mut self.luma, kept, high * wide);
        blacken_from(&mut self.rgb, kept * 3, high * wide * 3);
        Lines {
            first,
            luma: &mut self.luma[kept..],
            rgb: &mut self.rgb.as_chunks_mut::<3>().0[kept..],
        }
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
        self.carried = Carried::default();
    }

    /// The leading lines it carries of `drawing`.
    fn carried(&self, drawing: u64) -> usize {
        if self.carried.drawing == drawing {
            self.carried.lines.min(usize::from(self.height))
        } else {
            0
        }
    }
}

/// Makes `plane` `len` long: as it was up to `kept`, black from there on.
fn blacken_from(plane: &mut Vec<u8>, kept: usize, len: usize) {
    plane.truncate(kept);
    plane.resize(len, 0);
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

/// How many pictures a block held at one moment.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Mark {
    video: usize,
    images: usize,
}

impl Pictures {
    pub(crate) const fn mark(&self) -> Mark {
        Mark {
            video: self.video.len(),
            images: self.images.len(),
        }
    }

    /// Drops the pictures drawn since `mark`. The live ones become spares.
    pub(crate) fn rewind(&mut self, mark: Mark) {
        while self.video.len() > mark.video
            && let Some(picture) = self.video.pop()
        {
            self.keep(picture);
        }
        self.images.truncate(mark.images);
    }

    /// Moves the pictures of this block to `next`.
    pub(crate) fn leave_to(&mut self, next: &mut Self) {
        next.video.append(&mut self.video);
        next.images.append(&mut self.images);
    }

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

    /// A picture to redraw `drawing` on, only while someone watches: the spare that carries the
    /// most of it, as it was left.
    fn resume(&mut self, drawing: u64) -> Option<&mut VideoPicture> {
        if !self.pictures.watched {
            return None;
        }
        let spares = &mut self.pictures.spares;
        let most = (0..spares.len()).max_by_key(|&at| spares[at].carried(drawing));
        let picture = most.map_or_else(VideoPicture::default, |at| spares.swap_remove(at));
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

    /// A picture a viewer let go of, for a source that draws its frames elsewhere.
    pub fn take_spare(&mut self) -> Option<VideoPicture> {
        self.pictures.spares.pop()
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

impl Pacing {
    /// Whether a picture last shown at `shown` is due again at `now`.
    #[must_use]
    pub fn due(self, shown: Progress, now: Progress) -> bool {
        let grown = now.lines.saturating_sub(shown.lines);
        match self {
            Self::Lines(every) => grown >= every.max(1),
            Self::Share { min, share } => grown >= min.max(now.lines / share.max(1)).max(1),
            Self::Spaced(samples) => grown > 0 && now.at.saturating_sub(shown.at) >= samples,
        }
    }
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

/// A live picture to redraw. It carries its lines above `from` already.
pub struct Redraw<'o> {
    pub picture: &'o mut VideoPicture,
    pub from: usize,
}

/// The live view of a picture being drawn: redrawn at its pacing, only while someone watches.
#[derive(Debug)]
pub struct PictureFeed {
    pacing: Pacing,
    most: usize,
    shown: Progress,
    drawing: u64,
    settled: usize,
}

impl PictureFeed {
    #[must_use]
    pub const fn new(pacing: Pacing) -> Self {
        Self {
            pacing,
            most: 0,
            shown: Progress { lines: 0, at: 0 },
            drawing: 0,
            settled: 0,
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

    /// A new picture begins, or the one being drawn changed: the next redraw is due at once and
    /// draws it whole.
    pub const fn restart(&mut self) {
        self.shown.lines = 0;
        self.drawing = 0;
        self.settled = 0;
    }

    /// Line `line` changed after it was drawn. Had a redraw taken it for settled, the picture
    /// restarts.
    pub const fn rewrote(&mut self, line: usize) {
        if line < self.settled {
            self.restart();
        }
    }

    /// The picture to redraw the live view on, once `progress` makes it due and while someone
    /// watches. It comes empty, with the room the feed holds.
    pub fn redraw<'o>(
        &mut self,
        out: &'o mut ChannelOutputs,
        progress: impl Into<Progress>,
    ) -> Option<&'o mut VideoPicture> {
        self.extend(out, progress, 0).map(|redraw| redraw.picture)
    }

    /// Like [`Self::redraw`], for a picture whose first `settled` lines stay as drawn. The
    /// picture comes with the lines an earlier redraw left settled on it, so this one draws
    /// from [`Redraw::from`] on and costs what is new.
    pub fn extend<'o>(
        &mut self,
        out: &'o mut ChannelOutputs,
        progress: impl Into<Progress>,
        settled: usize,
    ) -> Option<Redraw<'o>> {
        let progress = progress.into();
        if !out.video_wanted() || !self.pacing.due(self.shown, progress) {
            return None;
        }
        self.shown = progress;
        if self.drawing == 0 {
            self.drawing = DRAWINGS.fetch_add(1, Ordering::Relaxed);
        }
        self.settled = self.settled.max(settled);
        let picture = out.resume(self.drawing)?;
        let from = picture.carried(self.drawing);
        if from == 0 {
            picture.clear();
        }
        picture.carried = Carried {
            drawing: self.drawing,
            lines: settled,
        };
        picture.hold(self.most);
        Some(Redraw { picture, from })
    }
}

/// How a picture's lines are drawn where that follows from the whole of it, as a stretch does.
/// It is held while the picture grows, so drawn lines stay as they are, and taken anew at its
/// pacing, where a change restarts the feed.
#[derive(Debug)]
pub struct Look<L> {
    pacing: Pacing,
    taken: Progress,
    held: Option<L>,
}

impl<L: Copy + PartialEq> Look<L> {
    #[must_use]
    pub const fn new(pacing: Pacing) -> Self {
        Self {
            pacing,
            taken: Progress { lines: 0, at: 0 },
            held: None,
        }
    }

    /// A new picture begins, or what the look follows from changed: the next is taken anew.
    pub const fn restart(&mut self) {
        self.held = None;
    }

    /// The look held.
    #[must_use]
    pub const fn held(&self) -> Option<L> {
        self.held
    }

    /// The look to draw with at `progress`: the one held, or `take`n anew once due, which
    /// restarts `feed` where it differs.
    pub fn at(
        &mut self,
        progress: impl Into<Progress>,
        feed: &mut PictureFeed,
        take: impl FnOnce() -> L,
    ) -> L {
        let progress = progress.into();
        if let Some(held) = self.held
            && !self.pacing.due(self.taken, progress)
        {
            return held;
        }
        let look = take();
        self.taken = progress;
        if self.held != Some(look) {
            self.held = Some(look);
            feed.restart();
        }
        look
    }
}

#[cfg(test)]
mod tests;
