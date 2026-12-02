use super::{BasebandError, Header, NO_START};
use crate::atsc3::alp::{self, LONGEST};

/// What a [`Deframer`] has seen; every count only grows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Baseband packets read.
    pub packets: u64,
    /// ALP packets delivered whole.
    pub alp: u64,
    /// Baseband packets missing, from counter gaps and from [`Deframer::lost`].
    pub lost: u64,
    /// ALP packets dropped because a loss or a contradiction cut them short.
    pub broken: u64,
    /// Baseband headers that did not parse.
    pub headers: u64,
    /// Payload bytes passed over while finding the next ALP packet start.
    pub skipped: u64,
}

/// Cuts the baseband packets of one PLP back into the ALP packets they carry, joining packets
/// split across baseband packets. After a loss it finds the next packet start from the pointer.
#[derive(Clone, Debug)]
pub struct Deframer {
    partial: Vec<u8>,
    synced: bool,
    next_counter: Option<u16>,
    report: Report,
}

impl Default for Deframer {
    fn default() -> Self {
        Self::new()
    }
}

impl Deframer {
    /// Holds room for the longest ALP packet, so reading never allocates.
    #[must_use]
    pub fn new() -> Self {
        Self {
            partial: Vec::with_capacity(LONGEST + super::LONGEST),
            synced: false,
            next_counter: None,
            report: Report::default(),
        }
    }

    #[must_use]
    pub const fn report(&self) -> Report {
        self.report
    }

    /// Forgets the stream, as after a retune.
    pub fn reset(&mut self) {
        self.partial.clear();
        self.synced = false;
        self.next_counter = None;
    }

    /// `count` baseband packets of this PLP failed to decode.
    pub fn lost(&mut self, count: u16) {
        self.report.lost += u64::from(count);
        self.next_counter = self.next_counter.map(|next| next.wrapping_add(count));
        self.desync();
    }

    /// Reads one descrambled baseband packet and hands every ALP packet it completes to
    /// `deliver`. A header that does not parse loses the packet and any ALP packet it held.
    pub fn push(
        &mut self,
        packet: &[u8],
        deliver: &mut impl FnMut(&[u8]),
    ) -> Result<(), BasebandError> {
        self.report.packets += 1;
        let header = match Header::parse(packet) {
            Ok(header) => header,
            Err(error) => {
                self.report.headers += 1;
                self.desync();
                return Err(error);
            }
        };
        self.check_counter(header.counter);
        let payload = &packet[header.size()..];
        let start = (header.pointer != NO_START).then_some(usize::from(header.pointer));
        if let Some(at) = self.resume(payload, start, deliver) {
            self.read_packets(&payload[at..], deliver);
        }
        Ok(())
    }

    fn check_counter(&mut self, counter: Option<u16>) {
        let Some(counter) = counter else {
            return;
        };
        if let Some(expected) = self.next_counter
            && counter != expected
        {
            self.report.lost += u64::from(counter.wrapping_sub(expected));
            self.desync();
        }
        self.next_counter = Some(counter.wrapping_add(1));
    }

    fn desync(&mut self) {
        if !self.partial.is_empty() {
            self.report.broken += 1;
            self.partial.clear();
        }
        self.synced = false;
    }

    /// Finishes the packet held from earlier ones and returns where fresh packets begin.
    fn resume(
        &mut self,
        payload: &[u8],
        start: Option<usize>,
        deliver: &mut impl FnMut(&[u8]),
    ) -> Option<usize> {
        if !self.synced {
            self.report.skipped += start.unwrap_or(payload.len()) as u64;
            self.synced = start.is_some();
            return start;
        }
        if self.partial.is_empty() {
            return self.lead_without_partial(payload, start);
        }
        let end = start.unwrap_or(payload.len());
        self.partial.extend_from_slice(&payload[..end]);
        match alp::packet_length(&self.partial) {
            Ok(Some(length)) if length == self.partial.len() => {
                deliver(&self.partial);
                self.report.alp += 1;
                self.partial.clear();
            }
            Ok(Some(length)) if length > self.partial.len() && start.is_none() => {}
            Ok(None) if start.is_none() => {}
            _ => self.desync_at(start, payload.len()),
        }
        start
    }

    /// Payload bytes before the pointer with nothing held to finish: a contradiction.
    fn lead_without_partial(&mut self, payload: &[u8], start: Option<usize>) -> Option<usize> {
        match start {
            Some(0) => Some(0),
            Some(at) => {
                self.report.broken += 1;
                self.report.skipped += at as u64;
                Some(at)
            }
            None => {
                self.report.broken += 1;
                self.report.skipped += payload.len() as u64;
                self.synced = false;
                None
            }
        }
    }

    fn desync_at(&mut self, start: Option<usize>, payload: usize) {
        self.report.broken += 1;
        self.partial.clear();
        if start.is_none() {
            self.synced = false;
            self.report.skipped += payload as u64;
        }
    }

    fn read_packets(&mut self, mut rest: &[u8], deliver: &mut impl FnMut(&[u8])) {
        while !rest.is_empty() {
            match alp::packet_length(rest) {
                Ok(Some(length)) if length <= rest.len() => {
                    deliver(&rest[..length]);
                    self.report.alp += 1;
                    rest = &rest[length..];
                }
                Ok(_) => {
                    self.partial.extend_from_slice(rest);
                    return;
                }
                Err(_) => {
                    self.report.broken += 1;
                    self.report.skipped += rest.len() as u64;
                    self.synced = false;
                    return;
                }
            }
        }
    }
}
