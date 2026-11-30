use std::{collections::VecDeque, sync::Arc};

use sdrmm_decoder::ChannelOutputs;
pub use sdrmm_decoder::VideoPicture;

pub(crate) const VIDEO_CHANNEL_CAP: usize = 8;
/// Live pictures a channel waits on to take back; an older one is left to its viewers.
const LENT: usize = 4;

#[derive(Clone, Debug)]
pub struct VideoPacket {
    pub seq: u32,
    pub timestamp: u64,
    pub picture: Arc<VideoPicture>,
}

/// Live pictures out with viewers. Once every viewer let go of one, it goes back to its channel,
/// which draws a later picture into the same memory instead of allocating on the DSP thread.
pub(crate) struct Lent {
    pictures: VecDeque<Arc<VideoPicture>>,
}

impl Default for Lent {
    fn default() -> Self {
        Self {
            pictures: VecDeque::with_capacity(LENT),
        }
    }
}

impl Lent {
    pub(crate) fn lend(&mut self, picture: VideoPicture) -> Arc<VideoPicture> {
        let shared = Arc::new(picture);
        if self.pictures.len() == LENT {
            self.pictures.pop_front();
        }
        self.pictures.push_back(shared.clone());
        shared
    }

    /// Hands every picture no viewer holds any more back through `outputs`.
    pub(crate) fn reclaim(&mut self, outputs: &mut ChannelOutputs) {
        let mut index = 0;
        while index < self.pictures.len() {
            if Arc::strong_count(&self.pictures[index]) > 1 {
                index += 1;
                continue;
            }
            if let Some(free) = self.pictures.remove(index)
                && let Ok(picture) = Arc::try_unwrap(free)
            {
                outputs.recycle(picture);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drawn(outputs: &mut ChannelOutputs) -> Option<*const u8> {
        outputs.show().map(|picture| {
            picture.planes(4, 4);
            picture.luma.as_ptr()
        })
    }

    #[test]
    fn a_picture_goes_back_once_every_viewer_let_go() {
        let mut lent = Lent::default();
        let mut channel = ChannelOutputs::default();
        let first = drawn(&mut channel);
        let picture = channel.drain_video().next().unwrap_or_default();
        let viewer = lent.lend(picture);
        let weak = Arc::downgrade(&viewer);
        let mut block = ChannelOutputs::default();
        lent.reclaim(&mut block);
        channel.hand_over(&mut block);
        assert_ne!(
            drawn(&mut channel),
            first,
            "a picture a viewer holds is not drawn over"
        );
        channel.reset();
        drop(viewer);
        let mut block = ChannelOutputs::default();
        lent.reclaim(&mut block);
        assert!(weak.upgrade().is_none());
        channel.hand_over(&mut block);
        channel.reset();
        let again = [drawn(&mut channel), drawn(&mut channel)];
        assert!(again.contains(&first), "the picture came back");
    }

    #[test]
    fn only_the_latest_few_are_waited_on() {
        let mut lent = Lent::default();
        let held: Vec<_> = (0..2 * LENT)
            .map(|_| lent.lend(VideoPicture::default()))
            .collect();
        assert_eq!(lent.pictures.len(), LENT);
        drop(held);
        let mut outputs = ChannelOutputs::default();
        lent.reclaim(&mut outputs);
        assert!(lent.pictures.is_empty());
    }
}
