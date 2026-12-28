mod eit;

use std::collections::VecDeque;

use num_complex::Complex;

use eit::{EitRestore, Lookahead, lookahead};

use super::{
    DecodeError,
    schedule::{Report, Scheduler},
    signalling::{Plp, Post, Pre},
};
use sdrmm_modem::dvb::{
    PACKET,
    bb::{Clock, Sink, TimedPacket, TransportError},
};

/// The packets one PLP decoded in a call, and where lost ones broke their count.
struct Arrivals {
    packets: Vec<TimedPacket>,
    /// How many packets came before the first loss, and before the last.
    holes: Option<(usize, usize)>,
}

impl Arrivals {
    fn new() -> Self {
        Self {
            packets: Vec::with_capacity(8192),
            holes: None,
        }
    }

    fn clear(&mut self) {
        self.packets.clear();
        self.holes = None;
    }

    fn before(&self) -> &[TimedPacket] {
        &self.packets[..self.holes.map_or(self.packets.len(), |(first, _)| first)]
    }

    fn between(&self) -> &[TimedPacket] {
        self.holes
            .map_or(&[], |(first, last)| &self.packets[first..last])
    }

    fn after(&self) -> &[TimedPacket] {
        self.holes.map_or(&[], |(_, last)| &self.packets[last..])
    }
}

impl Sink for Arrivals {
    fn remaining(&self) -> usize {
        self.packets.remaining()
    }

    fn packet(&mut self, data: [u8; PACKET], clock: Option<Clock>) -> Result<(), TransportError> {
        self.packets.packet(data, clock)
    }

    fn broken(&mut self) {
        let at = self.packets.len();
        self.holes = Some((self.holes.map_or(at, |(first, _)| first), at));
    }
}

fn emit(output: &mut Vec<[u8; PACKET]>, packet: [u8; PACKET]) -> Result<(), DecodeError> {
    if output.len() == output.capacity() {
        return Err(DecodeError::Capacity);
    }
    output.push(packet);
    Ok(())
}

#[derive(Clone, Copy, Default)]
struct Timing {
    counter: Option<(i64, u32, u8)>,
    presentation: Option<(i64, u64)>,
    period: Option<(i64, i64)>,
}

impl Timing {
    fn observe(&mut self, ordinal: i64, clock: Option<Clock>) {
        match clock {
            Some(Clock::Counter { value, bits }) => {
                if let Some((previous, reference, width)) = self.counter
                    && width == bits
                    && ordinal > previous
                {
                    let elapsed = (value.wrapping_sub(reference)) & ((1 << bits) - 1);
                    if elapsed > 0 {
                        self.period = Some((i64::from(elapsed), ordinal - previous));
                    }
                }
                self.counter = Some((ordinal, value, bits));
            }
            Some(Clock::Presentation(value)) => {
                if self.period.is_none()
                    && let Some((previous, reference)) = self.presentation
                    && value > reference
                    && ordinal > previous
                {
                    self.period = Some(((value - reference) as i64, ordinal - previous));
                }
                self.presentation = Some((ordinal, value));
            }
            None => {}
        }
    }
}

struct Merge {
    pending: [VecDeque<(i64, [u8; PACKET])>; 2],
    eit: EitRestore,
    next: [i64; 2],
    timing: [Timing; 2],
    offset: Option<i64>,
    /// After a loss, data packets go out unmerged until one meets its common packet again.
    passing: bool,
}

impl Default for Merge {
    fn default() -> Self {
        Self {
            pending: std::array::from_fn(|_| VecDeque::with_capacity(8192)),
            eit: EitRestore::default(),
            next: [0; 2],
            timing: [Timing::default(); 2],
            offset: None,
            passing: false,
        }
    }
}

impl Merge {
    fn reset(&mut self) {
        self.realign();
        self.eit.reset();
        self.passing = false;
    }

    /// Forgets what is queued and how the PLPs line up.
    fn realign(&mut self) {
        for queue in &mut self.pending {
            queue.clear();
        }
        self.next = [0; 2];
        self.timing = [Timing::default(); 2];
        self.offset = None;
    }

    /// Merges what both PLPs brought. A loss in either breaks the count that pairs them, so
    /// the data packets queued go out unmerged and the rest line up anew by their clocks.
    fn take(
        &mut self,
        arrivals: &[Arrivals; 2],
        output: &mut Vec<[u8; PACKET]>,
    ) -> Result<(), DecodeError> {
        for (stream, arrived) in arrivals.iter().enumerate() {
            self.append(stream, arrived.before())?;
        }
        self.drain(output)?;
        if arrivals.iter().all(|arrived| arrived.holes.is_none()) {
            return Ok(());
        }
        self.passing = true;
        self.pass_queued(output)?;
        for packet in arrivals[0].between() {
            self.pass(packet.data, output)?;
        }
        self.realign();
        self.eit.cut();
        for (stream, arrived) in arrivals.iter().enumerate() {
            self.append(stream, arrived.after())?;
        }
        self.drain(output)
    }

    fn pass_queued(&mut self, output: &mut Vec<[u8; PACKET]>) -> Result<(), DecodeError> {
        while let Some((_, packet)) = self.pending[0].pop_front() {
            self.pass(packet, output)?;
        }
        Ok(())
    }

    fn pass(
        &mut self,
        packet: [u8; PACKET],
        output: &mut Vec<[u8; PACKET]>,
    ) -> Result<(), DecodeError> {
        self.eit.observe(&packet);
        emit(output, packet)
    }

    fn append(&mut self, stream: usize, packets: &[TimedPacket]) -> Result<(), DecodeError> {
        for packet in packets {
            if self.pending[stream].len() == self.pending[stream].capacity() {
                if !self.passing || stream == 0 {
                    return Err(DecodeError::CommonPlp);
                }
                self.pending[stream].pop_front();
            }
            let ordinal = self.next[stream];
            self.timing[stream].observe(ordinal, packet.clock);
            self.pending[stream].push_back((ordinal, packet.data));
            self.next[stream] += 1;
        }
        Ok(())
    }

    fn align(&self) -> Option<i64> {
        let [data, common] = self.timing;
        let (ticks, slots) = data.period.or(common.period)?;
        let (a, b, elapsed) = if let (Some((a, ta)), Some((b, tb))) =
            (data.presentation, common.presentation)
        {
            (a, b, ta as i64 - tb as i64)
        } else if let (Some((a, ta, bits)), Some((b, tb, width))) = (data.counter, common.counter) {
            if bits != width {
                return None;
            }
            let period = 1_i64 << bits;
            let elapsed =
                (i64::from(ta) - i64::from(tb) + period / 2).rem_euclid(period) - period / 2;
            (a, b, elapsed)
        } else {
            return None;
        };
        let numerator = elapsed * slots;
        let rounded = (numerator.abs() + ticks / 2) / ticks * numerator.signum();
        Some(b - a + rounded)
    }

    fn drain(&mut self, output: &mut Vec<[u8; PACKET]>) -> Result<(), DecodeError> {
        if self.offset.is_none() {
            self.offset = self.align();
        }
        let Some(offset) = self.offset else {
            return if self.passing {
                self.pass_queued(output)
            } else {
                Ok(())
            };
        };
        while let (Some(&(data_index, data)), Some(&(common_index, common))) =
            (self.pending[0].front(), self.pending[1].front())
        {
            match (data_index + offset).cmp(&common_index) {
                std::cmp::Ordering::Less => {
                    self.pending[0].pop_front();
                    if self.passing {
                        self.pass(data, output)?;
                    }
                }
                std::cmp::Ordering::Greater => {
                    self.pending[1].pop_front();
                }
                std::cmp::Ordering::Equal => {
                    let null = data[1] & 0x1f == 0x1f && data[2] == 0xff;
                    let mut packet = if null { common } else { data };
                    let next = if null && self.eit.wants_next(&common) {
                        match lookahead(common_index, self.pending[1].iter().skip(1)) {
                            Lookahead::Found(next) => Some(next),
                            Lookahead::Pending => return Ok(()),
                            Lookahead::Absent => None,
                        }
                    } else {
                        None
                    };
                    if null {
                        self.eit.restore(&mut packet, next.as_ref());
                    } else {
                        self.eit.observe(&packet);
                    }
                    emit(output, packet)?;
                    self.passing = false;
                    self.pending[0].pop_front();
                    self.pending[1].pop_front();
                }
            }
        }
        Ok(())
    }
}

pub(super) struct Multiplex {
    data: Scheduler,
    common: Scheduler,
    merged: Merge,
    packets: [Arrivals; 2],
    group: Option<(u8, u8)>,
    emitted: u32,
}

impl Multiplex {
    pub fn new(beside: bool) -> Result<Self, DecodeError> {
        Ok(Self {
            data: Scheduler::new(beside)?,
            common: Scheduler::new(beside)?,
            merged: Merge::default(),
            packets: std::array::from_fn(|_| Arrivals::new()),
            group: None,
            emitted: 0,
        })
    }

    pub fn reset(&mut self) {
        self.data.reset();
        self.common.reset();
        self.merged.reset();
        self.group = None;
    }

    pub fn selected(&self) -> Option<Plp> {
        self.data.selected()
    }

    pub fn request_tap(&mut self) {
        self.data.request_tap();
    }

    pub fn tapped(&self) -> Option<(&[Complex<f32>], super::Constellation)> {
        self.data.tapped()
    }

    pub fn release_tap(&mut self) {
        self.data.release_tap();
    }

    pub fn report(&self) -> Report {
        let mut report = self.data.report();
        let common = self.common.report();
        report.packets = self.emitted;
        report.errors = report.errors.saturating_add(common.errors);
        if self.group.is_some() {
            report.last_error = report.last_error.or(common.last_error);
        }
        report
    }

    pub fn begin(
        &mut self,
        pre: Pre,
        post: &Post,
        id: Option<u8>,
        origin: u64,
    ) -> Result<(), DecodeError> {
        if pre.rf_count != 1 {
            return Err(DecodeError::Stream);
        }
        let data = post.select(id).ok_or(DecodeError::Plp)?;
        let common = post.plps[..post.count]
            .iter()
            .flatten()
            .find(|p| p.kind == 0 && p.group == data.group)
            .copied();
        let group = common.map(|p| (data.id, p.id));
        if group != self.group {
            self.reset();
        }
        self.group = group;
        let generation = (self.data.generation(), self.common.generation());
        self.data.begin_plp(pre, post, data, origin)?;
        if let Some(plp) = common {
            if plp.payload != 3 {
                return Err(DecodeError::Stream);
            }
            self.common.begin_plp(pre, post, plp, origin)?;
        }
        if generation != (self.data.generation(), self.common.generation()) {
            self.merged.reset();
        }
        Ok(())
    }

    pub fn push(
        &mut self,
        address: usize,
        cells: &[Complex<f32>],
        gains: &[f32],
        noise: f32,
        output: &mut Vec<[u8; PACKET]>,
    ) -> Result<(), DecodeError> {
        let before = output.len();
        if self.group.is_none() {
            self.data.push(address, cells, gains, noise, output)?;
        } else {
            self.packets.iter_mut().for_each(Arrivals::clear);
            self.data
                .push_to(address, cells, gains, noise, &mut self.packets[0])?;
            self.common
                .push_to(address, cells, gains, noise, &mut self.packets[1])?;
            self.merged.take(&self.packets, output)?;
        }
        self.emitted = self.emitted.saturating_add((output.len() - before) as u32);
        Ok(())
    }

    /// Decodes what both PLPs still hold queued, so the stream ends with all it carried.
    pub fn finish(
        &mut self,
        noise: f32,
        output: &mut Vec<[u8; PACKET]>,
    ) -> Result<(), DecodeError> {
        let before = output.len();
        if self.group.is_none() {
            self.data.finish(noise, output);
        } else {
            self.packets.iter_mut().for_each(Arrivals::clear);
            self.data.finish(noise, &mut self.packets[0]);
            self.common.finish(noise, &mut self.packets[1]);
            self.merged.take(&self.packets, output)?;
        }
        self.emitted = self.emitted.saturating_add((output.len() - before) as u32);
        Ok(())
    }

    pub fn end(&mut self) -> Result<(), DecodeError> {
        self.data.end()?;
        if self.group.is_some() {
            self.common.end()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
