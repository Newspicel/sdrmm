use crate::{
    CpsError, Image, RadioModel, RadioSession, Region, RegionKind, bits::is_erased,
    image::changed_blocks,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Progress {
    pub step: String,
    pub done: u64,
    pub total: u64,
}

pub trait TransferControl: Send {
    fn cancelled(&self) -> bool {
        false
    }

    fn report(&self, progress: Progress) {
        let _ = progress;
    }
}

#[derive(Default)]
pub struct Silent;

impl TransferControl for Silent {}

const ATTEMPTS: u32 = 3;

struct Unit {
    blocks: Vec<(u32, Vec<u8>)>,
    erases: bool,
}

/// What a write sends, in steps that each leave the radio consistent.
pub struct WritePlan {
    units: Vec<Unit>,
    at_once: bool,
}

impl WritePlan {
    /// Reads what else an erase would take along, so it can be sent back with the changes.
    pub fn new(
        session: &mut dyn RadioSession,
        before: &Image,
        after: &Image,
        control: &dyn TransferControl,
    ) -> Result<Self, CpsError> {
        let block = session.block_size().max(1);
        let changes = changed_blocks(before, after, block);
        let mut regions = Vec::new();
        let mut units = Vec::new();
        for (addr, data) in changes {
            match session.erase_unit(addr) {
                None => units.push(Unit {
                    blocks: vec![(addr, data)],
                    erases: false,
                }),
                Some(region) if !regions.contains(&region) => regions.push(region),
                Some(_) => {}
            }
        }
        let total = regions.iter().map(|region| u64::from(region.len)).sum();
        let mut done = 0;
        for region in regions {
            let mut data = Vec::with_capacity(region.len as usize);
            for addr in (region.addr..region.end()).step_by(block as usize) {
                if control.cancelled() {
                    return Err(CpsError::Cancelled);
                }
                let take = block.min(region.end() - addr) as usize;
                if let Some(held) = before.get(addr, take) {
                    data.extend_from_slice(held);
                } else {
                    let at = data.len();
                    data.resize(at + take, 0);
                    session.read(addr, &mut data[at..])?;
                }
                done += take as u64;
                control.report(Progress {
                    step: "preparing".to_owned(),
                    done,
                    total,
                });
            }
            after.copy_onto(region.addr, &mut data);
            units.push(Unit {
                blocks: unit_blocks(session, region, &data, block),
                erases: true,
            });
        }
        Ok(Self {
            units,
            at_once: session.writes_at_once(),
        })
    }

    #[must_use]
    pub fn bytes(&self) -> u64 {
        self.units.iter().map(Unit::bytes).sum()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.units.is_empty()
    }
}

impl Unit {
    fn bytes(&self) -> u64 {
        self.blocks.iter().map(|(_, data)| data.len() as u64).sum()
    }
}

/// An empty unit still takes one block, since only a write erases what it held.
fn unit_blocks(
    session: &dyn RadioSession,
    region: Region,
    data: &[u8],
    block: u32,
) -> Vec<(u32, Vec<u8>)> {
    let all = || {
        (region.addr..)
            .step_by(block as usize)
            .zip(data.chunks(block as usize))
    };
    let own = |block: (u32, &[u8])| (block.0, block.1.to_vec());
    let mut blocks: Vec<_> = all()
        .filter(|(addr, data)| !session.skips(*addr, data))
        .map(own)
        .collect();
    if blocks.is_empty() {
        blocks.extend(all().take(1).map(own));
    }
    blocks
}

pub struct Transfer;

impl Transfer {
    pub fn read(
        model: &dyn RadioModel,
        session: &mut dyn RadioSession,
        control: &dyn TransferControl,
    ) -> Result<Image, CpsError> {
        let mut image = Image::new();
        let mut sweep = Sweep {
            session,
            control,
            erased: model.erased_byte(),
            done: 0,
            total: model.transfer_bytes(),
        };
        sweep.read(model.regions(), &mut image)?;
        let listed = model.listed(&image);
        sweep.total += listed
            .iter()
            .map(|region| u64::from(region.len))
            .sum::<u64>();
        sweep.read(&listed, &mut image)?;
        control.report(Progress {
            step: "done".to_owned(),
            done: sweep.total,
            total: sweep.total,
        });
        Ok(image)
    }

    /// Reads back what a write sent.
    pub fn verify(
        session: &mut dyn RadioSession,
        plan: &WritePlan,
        control: &dyn TransferControl,
    ) -> Result<(), CpsError> {
        let total = plan.bytes();
        let mut done = 0;
        for (addr, wanted) in plan.units.iter().flat_map(|unit| &unit.blocks) {
            if control.cancelled() {
                return Err(CpsError::Cancelled);
            }
            let mut held = vec![0; wanted.len()];
            session.read(*addr, &mut held)?;
            if held != *wanted {
                return Err(CpsError::NotKept { addr: *addr });
            }
            done += wanted.len() as u64;
            control.report(Progress {
                step: "checking".to_owned(),
                done,
                total,
            });
        }
        Ok(())
    }

    /// Cancelling takes effect between the steps of the plan, never inside an erased stretch.
    pub fn write(
        session: &mut dyn RadioSession,
        plan: &WritePlan,
        control: &dyn TransferControl,
    ) -> Result<u64, CpsError> {
        let total = plan.bytes();
        let mut done = 0u64;
        for (index, unit) in plan.units.iter().enumerate() {
            if control.cancelled() && !(plan.at_once && index > 0) {
                return Err(CpsError::Cancelled);
            }
            let mut attempt = 1;
            while let Err(error) = write_unit(session, unit, done, total, control) {
                if !unit.erases || attempt == ATTEMPTS {
                    return Err(error);
                }
                tracing::warn!(%error, attempt, "a radio write is sent again");
                attempt += 1;
            }
            done += unit.bytes();
        }
        Ok(done)
    }
}

struct Sweep<'a> {
    session: &'a mut dyn RadioSession,
    control: &'a dyn TransferControl,
    erased: u8,
    done: u64,
    total: u64,
}

/// How far apart the blocks are that stand for the unread end of a packed region.
const SAMPLE_EVERY: u32 = 16;

impl Sweep<'_> {
    fn read(&mut self, regions: &[Region], image: &mut Image) -> Result<(), CpsError> {
        let block = self.session.block_size().max(1);
        for region in regions {
            let end = self.done + u64::from(region.len);
            match region.kind {
                RegionKind::Fixed => {
                    self.span(region, 0, block, None, image)?;
                }
                RegionKind::Sparse {
                    stop_after_empty, ..
                } => {
                    let chunk = chunk_size(region.kind, block);
                    self.span(region, 0, chunk, Some(stop_after_empty), image)?;
                }
                RegionKind::Packed { stop_after_empty } => {
                    let read = self.span(region, 0, block, Some(stop_after_empty), image)?;
                    if self.sample_is_erased(region, read, block)? {
                        image.allocate(region.addr, region.len, self.erased);
                    } else {
                        self.span(region, read, block, None, image)?;
                    }
                }
            }
            self.done = end;
        }
        Ok(())
    }

    /// Reads a region from `offset` on and says how far it got.
    fn span(
        &mut self,
        region: &Region,
        mut offset: u32,
        chunk: u32,
        stop_after_empty: Option<u32>,
        image: &mut Image,
    ) -> Result<u32, CpsError> {
        let mut empty_run = 0u32;
        while offset < region.len && stop_after_empty.is_none_or(|stop| empty_run < stop) {
            if self.control.cancelled() {
                return Err(CpsError::Cancelled);
            }
            let take = chunk.min(region.len - offset);
            let addr = region.addr + offset;
            image.allocate(addr, take, self.erased);
            let slot = image
                .get_mut(addr, take as usize)
                .ok_or(CpsError::MissingRegion {
                    addr,
                    len: take as usize,
                })?;
            self.session.read(addr, slot)?;
            empty_run = if is_erased(slot) { empty_run + 1 } else { 0 };
            offset += take;
            self.done += u64::from(take);
            self.control.report(Progress {
                step: region.name.to_owned(),
                done: self.done,
                total: self.total,
            });
        }
        Ok(offset)
    }

    fn sample_is_erased(
        &mut self,
        region: &Region,
        from: u32,
        block: u32,
    ) -> Result<bool, CpsError> {
        let mut held = vec![0; block as usize];
        let blocks = (from..region.len).step_by(block as usize);
        for offset in blocks
            .skip(SAMPLE_EVERY as usize - 1)
            .step_by(SAMPLE_EVERY as usize)
        {
            if self.control.cancelled() {
                return Err(CpsError::Cancelled);
            }
            let take = block.min(region.len - offset) as usize;
            self.session.read(region.addr + offset, &mut held[..take])?;
            if held[..take].iter().any(|byte| *byte != self.erased) {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

fn write_unit(
    session: &mut dyn RadioSession,
    unit: &Unit,
    mut done: u64,
    total: u64,
    control: &dyn TransferControl,
) -> Result<(), CpsError> {
    for (addr, data) in &unit.blocks {
        session.write(*addr, data)?;
        done += data.len() as u64;
        control.report(Progress {
            step: "writing".to_owned(),
            done,
            total,
        });
    }
    Ok(())
}

fn chunk_size(kind: RegionKind, block: u32) -> u32 {
    match kind {
        RegionKind::Sparse { stride, .. } if stride > 0 => stride.div_ceil(block) * block,
        _ => block,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
    };

    use sdrmm_wire::cps::{Codeplug, ConversionReport, RadioIdent, RadioModelDescriptor};

    use super::*;
    use crate::{Region, SerialLink, registry::test_support::demo_descriptor};

    struct StubModel;

    static REGIONS: &[Region] = &[
        Region::fixed("head", 0x0000, 64),
        Region::sparse("body", 0x1000, 512, 64, 2),
    ];

    impl RadioModel for StubModel {
        fn descriptor(&self) -> RadioModelDescriptor {
            demo_descriptor()
        }

        fn regions(&self) -> &'static [Region] {
            REGIONS
        }

        fn open(&self, _link: Box<dyn SerialLink>) -> Result<Box<dyn RadioSession>, CpsError> {
            Err(CpsError::Transport("stub".to_owned()))
        }

        fn decode(&self, _image: &Image) -> Result<Codeplug, CpsError> {
            Ok(Codeplug::empty())
        }

        fn encode(
            &self,
            _codeplug: &Codeplug,
            _image: &mut Image,
        ) -> Result<ConversionReport, CpsError> {
            Err(CpsError::Codeplug("stub".to_owned()))
        }
    }

    #[derive(Default)]
    struct StubSession {
        reads: Arc<AtomicU32>,
        writes: Arc<AtomicU32>,
        erases: Option<Region>,
        failures: u32,
    }

    impl RadioSession for StubSession {
        fn identify(&mut self) -> Result<RadioIdent, CpsError> {
            Err(CpsError::Transport("stub".to_owned()))
        }

        fn block_size(&self) -> u32 {
            16
        }

        fn erase_unit(&self, _addr: u32) -> Option<Region> {
            self.erases
        }

        fn read(&mut self, addr: u32, buffer: &mut [u8]) -> Result<(), CpsError> {
            self.reads.fetch_add(1, Ordering::Relaxed);
            let filled = if addr < 0x1080 { 0x5a } else { 0 };
            buffer.fill(filled);
            Ok(())
        }

        fn write(&mut self, _addr: u32, _data: &[u8]) -> Result<(), CpsError> {
            self.writes.fetch_add(1, Ordering::Relaxed);
            if self.failures > 0 {
                self.failures -= 1;
                return Err(CpsError::Transport("stub".to_owned()));
            }
            Ok(())
        }

        fn finish(&mut self) -> Result<(), CpsError> {
            Ok(())
        }
    }

    #[derive(Default)]
    struct Cancelling(AtomicBool);

    impl TransferControl for Cancelling {
        fn cancelled(&self) -> bool {
            self.0.swap(true, Ordering::Relaxed)
        }
    }

    #[test]
    fn a_sparse_chunk_covers_a_whole_element_even_when_the_stride_is_ragged() {
        assert_eq!(
            chunk_size(
                RegionKind::Sparse {
                    stride: 200,
                    stop_after_empty: 4
                },
                16
            ),
            208
        );
        assert_eq!(
            chunk_size(
                RegionKind::Sparse {
                    stride: 128,
                    stop_after_empty: 4
                },
                16
            ),
            128
        );
        assert_eq!(chunk_size(RegionKind::Fixed, 1024), 1024);
    }

    #[test]
    fn a_sparse_region_stops_after_the_configured_run_of_empty_elements() {
        let reads = Arc::new(AtomicU32::new(0));
        let mut session = StubSession {
            reads: reads.clone(),
            ..StubSession::default()
        };
        let image = Transfer::read(&StubModel, &mut session, &Silent).expect("read");
        assert_eq!(image.get(0x0000, 64), Some([0x5a; 64].as_slice()));
        assert_eq!(reads.load(Ordering::Relaxed), 4 + 4);
        assert_eq!(image.get(0x1000, 128).map(<[u8]>::len), Some(128));
        assert_eq!(image.get(0x11c0, 8), None);
    }

    struct Flash {
        bytes: Vec<u8>,
        reads: usize,
    }

    impl RadioSession for Flash {
        fn identify(&mut self) -> Result<RadioIdent, CpsError> {
            Err(CpsError::Transport("stub".to_owned()))
        }

        fn block_size(&self) -> u32 {
            16
        }

        fn read(&mut self, addr: u32, buffer: &mut [u8]) -> Result<(), CpsError> {
            self.reads += 1;
            let at = addr as usize;
            buffer.copy_from_slice(&self.bytes[at..at + buffer.len()]);
            Ok(())
        }

        fn write(&mut self, _addr: u32, _data: &[u8]) -> Result<(), CpsError> {
            Ok(())
        }

        fn finish(&mut self) -> Result<(), CpsError> {
            Ok(())
        }
    }

    fn sweep_packed(bytes: Vec<u8>) -> (Image, Flash) {
        let mut session = Flash { bytes, reads: 0 };
        let mut image = Image::new();
        Sweep {
            session: &mut session,
            control: &Silent,
            erased: 0xff,
            done: 0,
            total: 0,
        }
        .read(&[Region::packed("packed", 0, 1024, 2)], &mut image)
        .expect("read");
        (image, session)
    }

    #[test]
    fn a_packed_region_skips_its_erased_end_but_counts_it_as_read() {
        let mut bytes = vec![0xff; 1024];
        bytes[..20].fill(1);
        let (image, session) = sweep_packed(bytes.clone());
        assert_eq!(image.get(0, 1024), Some(bytes.as_slice()));
        assert_eq!(session.reads, 4 + 3);
    }

    #[test]
    fn a_packed_region_with_something_behind_a_gap_is_read_whole() {
        let mut bytes = vec![0xff; 1024];
        bytes[400..900].fill(1);
        let (image, _) = sweep_packed(bytes.clone());
        assert_eq!(image.get(0, 1024), Some(bytes.as_slice()));
    }

    #[test]
    fn only_changed_blocks_reach_the_radio() {
        let mut session = StubSession::default();
        let (before, after) = one_byte_apart();
        let plan = WritePlan::new(&mut session, &before, &after, &Silent).expect("plan");
        let sent = Transfer::write(&mut session, &plan, &Silent).expect("write");
        assert_eq!(sent, 16);
        assert_eq!(session.writes.load(Ordering::Relaxed), 1);
    }

    fn one_byte_apart() -> (Image, Image) {
        let mut before = Image::new();
        before.allocate(0, 64, 0);
        let mut after = before.clone();
        after.put(32, &[1]);
        (before, after)
    }

    #[test]
    fn a_change_in_an_erased_stretch_sends_all_of_it_and_starts_over_when_it_fails() {
        let mut session = StubSession {
            erases: Some(Region::fixed("head", 0, 64)),
            failures: 1,
            ..StubSession::default()
        };
        let (before, after) = one_byte_apart();
        let plan = WritePlan::new(&mut session, &before, &after, &Silent).expect("plan");
        assert_eq!(plan.bytes(), 64);
        let sent = Transfer::write(&mut session, &plan, &Silent).expect("write");
        assert_eq!(sent, 64);
        assert_eq!(session.writes.load(Ordering::Relaxed), 1 + 4);

        session.failures = u32::MAX;
        assert!(Transfer::write(&mut session, &plan, &Silent).is_err());
    }

    #[test]
    fn an_older_backup_is_completed_from_what_the_radio_holds() {
        let mut session = StubSession {
            erases: Some(Region::fixed("head", 0, 64)),
            ..StubSession::default()
        };
        let mut before = Image::new();
        before.allocate(0, 64, 7);
        let mut backup = Image::new();
        backup.put(0, &[9; 16]);
        let plan = WritePlan::new(&mut session, &before, &backup, &Silent).expect("plan");
        let sent: Vec<u8> = plan.units[0]
            .blocks
            .iter()
            .flat_map(|(_, data)| data.clone())
            .collect();
        assert_eq!(sent[..16], [9; 16]);
        assert_eq!(sent[16..], [7; 48]);
    }

    #[test]
    fn a_cancelled_transfer_stops_instead_of_finishing() {
        let mut session = StubSession::default();
        let error = Transfer::read(&StubModel, &mut session, &Cancelling::default())
            .expect_err("cancelled");
        assert!(error.is_cancelled(), "{error}");
    }
}
