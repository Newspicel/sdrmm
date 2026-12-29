use std::time::Duration;

use sdrmm_wire::cps::{Codeplug, ConversionReport, RadioIdent, RadioLimits, RadioModelDescriptor};

use crate::{CpsError, Image, Region, SerialLink};

/// A radio that starts over after every session, and drops off its port while it does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Restart {
    pub leaves_within: Duration,
    pub back_within: Duration,
}

pub trait RadioSession: Send {
    fn identify(&mut self) -> Result<RadioIdent, CpsError>;
    fn block_size(&self) -> u32;
    /// The memory erased by a write to its first block. Changing any of it means sending all of
    /// it, first block first.
    fn erase_unit(&self, addr: u32) -> Option<Region> {
        let _ = addr;
        None
    }
    /// Blocks of an erase unit that need no write, or take none.
    fn skips(&self, addr: u32, data: &[u8]) -> bool {
        let _ = (addr, data);
        false
    }
    /// The radio keeps what it was sent only once the session ends, so a write is all or nothing.
    fn writes_at_once(&self) -> bool {
        false
    }
    fn read(&mut self, addr: u32, buffer: &mut [u8]) -> Result<(), CpsError>;
    fn write(&mut self, addr: u32, data: &[u8]) -> Result<(), CpsError>;
    fn finish(&mut self) -> Result<(), CpsError>;
}

pub trait RadioModel: Send + Sync {
    fn descriptor(&self) -> RadioModelDescriptor;

    fn limits(&self) -> RadioLimits {
        self.descriptor().limits
    }

    fn regions(&self) -> &'static [Region];

    /// What to read besides, found in what the regions held.
    fn listed(&self, image: &Image) -> Vec<Region> {
        let _ = image;
        Vec::new()
    }

    fn restart(&self) -> Option<Restart> {
        None
    }

    fn baud(&self) -> u32 {
        115_200
    }

    fn open(&self, link: Box<dyn SerialLink>) -> Result<Box<dyn RadioSession>, CpsError>;

    fn blank_image(&self) -> Image {
        let mut image = Image::new();
        for region in self.regions() {
            image.allocate(region.addr, region.len, self.erased_byte());
        }
        image
    }

    fn erased_byte(&self) -> u8 {
        0x00
    }

    fn decode(&self, image: &Image) -> Result<Codeplug, CpsError>;

    fn encode(&self, codeplug: &Codeplug, image: &mut Image) -> Result<ConversionReport, CpsError>;

    fn transfer_bytes(&self) -> u64 {
        self.regions()
            .iter()
            .map(|region| u64::from(region.len))
            .sum()
    }
}
