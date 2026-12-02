use std::collections::VecDeque;

use super::{BasebandError, COUNTER, Extension, Header, NO_START, Optional, PADDING};

/// Maps ALP packets into baseband packets in order, splitting at packet ends and padding in
/// the header as A/322 5.2.1 asks. For transmitters and tests; the packets come out unscrambled.
#[derive(Clone, Debug)]
pub struct Packer {
    size: usize,
    stream: VecDeque<u8>,
    starts: VecDeque<usize>,
    sent: usize,
    counter: Option<u16>,
}

impl Packer {
    /// Packets of `size` bytes, with a counter extension when `counter` is set.
    #[must_use]
    pub fn new(size: usize, counter: bool) -> Self {
        Self {
            size,
            stream: VecDeque::new(),
            starts: VecDeque::new(),
            sent: 0,
            counter: counter.then_some(0),
        }
    }

    pub fn push(&mut self, alp: &[u8]) {
        self.starts.push_back(self.sent + self.stream.len());
        self.stream.extend(alp);
    }

    /// ALP bytes not yet placed in a packet.
    #[must_use]
    pub fn pending(&self) -> usize {
        self.stream.len()
    }

    /// Writes the next baseband packet into `packet`, padding it when too few bytes wait.
    pub fn fill(&mut self, packet: &mut [u8]) -> Result<(), BasebandError> {
        let packet = packet.get_mut(..self.size).ok_or(BasebandError::Room)?;
        let header = self.plan()?;
        let length = header.write(packet)?;
        let payload = &mut packet[length..];
        let room = payload.len();
        if room > self.stream.len() {
            return Err(BasebandError::Room);
        }
        for (out, byte) in payload.iter_mut().zip(self.stream.drain(..room)) {
            *out = byte;
        }
        self.sent += room;
        while self.starts.front().is_some_and(|&start| start < self.sent) {
            self.starts.pop_front();
        }
        self.counter = self.counter.map(|counter| counter.wrapping_add(1));
        Ok(())
    }

    /// The header that makes header and waiting bytes fill the packet exactly.
    fn plan(&self) -> Result<Header, BasebandError> {
        let mut header = self.header(0, false);
        let fits = |header: &Header| header.size() + self.stream.len() >= self.size;
        if fits(&header) {
            return Ok(self.pointed(header));
        }
        let deficit = self.size - self.stream.len();
        header = match self.counter {
            Some(_) if (5..=34).contains(&deficit) => self.header(deficit - 5, false),
            Some(_) if deficit > 34 => self.header(deficit - 6, true),
            None if deficit == 2 => Header {
                wide: true,
                ..header
            },
            None if deficit > 2 => self.header(deficit - 2, false),
            _ => return Err(BasebandError::Room),
        };
        if header.size() + self.stream.len() == self.size {
            Ok(self.pointed(header))
        } else {
            Err(BasebandError::Room)
        }
    }

    /// A header holding `padding` bytes beyond any counter.
    fn header(&self, padding: usize, long: bool) -> Header {
        let optional = match (self.counter, padding) {
            (Some(_), _) => {
                let extension = Extension {
                    kind: COUNTER,
                    length: 2 + padding as u16,
                };
                if long {
                    Optional::Long(extension)
                } else {
                    Optional::Short(extension)
                }
            }
            (None, 0) => Optional::Absent,
            (None, 1..=32) => Optional::Short(Extension {
                kind: PADDING,
                length: padding as u16 - 1,
            }),
            (None, _) => Optional::Long(Extension {
                kind: PADDING,
                length: padding as u16 - 2,
            }),
        };
        Header::new(0, optional, self.counter)
    }

    /// `header` with the pointer to the first packet starting in its payload, widened when
    /// the pointer needs the two-byte base field.
    fn pointed(&self, mut header: Header) -> Header {
        header.pointer = self.pointer(self.size - header.size());
        if !header.wide && header.pointer >= 128 {
            header.wide = true;
            header.pointer = self.pointer(self.size - header.size());
        }
        header
    }

    fn pointer(&self, payload: usize) -> u16 {
        self.starts
            .front()
            .map(|&start| start - self.sent)
            .filter(|&offset| offset < payload)
            .map_or(NO_START, |offset| offset as u16)
    }
}
