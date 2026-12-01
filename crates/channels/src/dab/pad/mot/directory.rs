use std::collections::{BTreeMap, BTreeSet};

use sdrmm_dsp::Pending;
use sdrmm_wire::BroadcastData;

use super::{TransportId, entity::Entity, group::SegmentNumber, header::Header, object};

/// The fixed fields that open a directory, up to its extension length, EN 301 234 clause 7.2.2.
const FIXED: usize = 13;
const SIZE_MASK: u32 = 0x3fff_ffff;
const MAX_BODIES: usize = 16;
/// Data groups a body may wait for its next segment before it counts as lost: a few laps of a
/// busy carousel.
const MAX_BODY_AGE: u64 = 4_096;

/// A carousel in directory mode: one directory lists the header of every object, whose bodies
/// then arrive under their own `TransportId` with no header group of their own.
pub(super) struct Directory {
    transport_id: Option<u16>,
    entity: Entity,
    headers: BTreeMap<u16, Vec<u8>>,
    bodies: Pending<TransportId, Entity>,
    delivered: BTreeSet<u16>,
    dropped: u32,
}

impl Default for Directory {
    fn default() -> Self {
        Self {
            transport_id: None,
            entity: Entity::default(),
            headers: BTreeMap::new(),
            bodies: Pending::idle(MAX_BODIES, MAX_BODY_AGE),
            delivered: BTreeSet::new(),
            dropped: 0,
        }
    }
}

impl Directory {
    pub(super) fn segment(
        &mut self,
        transport_id: u16,
        segment: SegmentNumber,
        payload: &[u8],
        now: u64,
    ) -> Result<Option<BroadcastData>, &'static str> {
        if self.transport_id != Some(transport_id) {
            self.transport_id = Some(transport_id);
            self.entity = Entity::default();
        }
        let fresh = self.entity.assembled().is_none();
        if self.entity.store(segment, payload).is_err() {
            self.entity = Entity::default();
            self.entity.store(segment, payload).ok();
            return Err("MOT segment differs from its earlier copy");
        }
        if !fresh {
            return Ok(None);
        }
        let Some(bytes) = self.entity.assembled() else {
            return Ok(None);
        };
        self.headers = entries(&bytes)?;
        let headers = &self.headers;
        self.delivered.retain(|id| headers.contains_key(id));
        while self
            .bodies
            .take_where(|id, _| !headers.contains_key(&id.0))
            .is_some()
        {}
        self.finish_any(now)
    }

    /// Whether `transport_id` is listed, so a body begun before the directory can join it.
    pub(super) fn lists(&self, transport_id: u16) -> bool {
        self.headers.contains_key(&transport_id)
    }

    pub(super) fn adopt(
        &mut self,
        transport_id: TransportId,
        body: Entity,
        now: u64,
    ) -> Result<Option<BroadcastData>, &'static str> {
        if self.delivered.contains(&transport_id.0) {
            return Ok(None);
        }
        *self.body_entry(transport_id, now) = body;
        self.finish(transport_id, now)
    }

    pub(super) fn body(
        &mut self,
        transport_id: TransportId,
        segment: SegmentNumber,
        payload: &[u8],
        now: u64,
    ) -> Result<Option<BroadcastData>, &'static str> {
        if self.delivered.contains(&transport_id.0) {
            return Ok(None);
        }
        let body = self.body_entry(transport_id, now);
        if body.store(segment, payload).is_err() {
            *body = Entity::default();
            body.store(segment, payload).ok();
            return Err("MOT segment differs from its earlier copy");
        }
        self.finish(transport_id, now)
    }

    /// Objects that aged or were pushed out unfinished since the last call.
    pub(super) fn take_dropped(&mut self) -> u32 {
        std::mem::take(&mut self.dropped)
    }

    fn body_entry(&mut self, transport_id: TransportId, now: u64) -> &mut Entity {
        let dropped = &mut self.dropped;
        self.bodies
            .entry(transport_id, now, Entity::default, |_, _, _| *dropped += 1)
            .into_mut()
    }

    fn finish_any(&mut self, now: u64) -> Result<Option<BroadcastData>, &'static str> {
        let headers = &self.headers;
        let ready = self
            .bodies
            .find(now, |id, body| {
                headers.contains_key(&id.0) && body.assembled().is_some()
            })
            .map(|held| *held.key());
        match ready {
            Some(id) => self.finish(id, now),
            None => Ok(None),
        }
    }

    fn finish(
        &mut self,
        transport_id: TransportId,
        now: u64,
    ) -> Result<Option<BroadcastData>, &'static str> {
        let Some(header) = self.headers.get(&transport_id.0) else {
            return Ok(None);
        };
        let Some(body) = self.bodies.get(&transport_id, now) else {
            return Ok(None);
        };
        let Some(bytes) = body.assembled() else {
            return Ok(None);
        };
        body.take();
        self.delivered.insert(transport_id.0);
        object(header, bytes).map(Some)
    }
}

/// The header of each object an MOT directory lists, by `TransportId`.
fn entries(bytes: &[u8]) -> Result<BTreeMap<u16, Vec<u8>>, &'static str> {
    let fixed = bytes
        .first_chunk::<FIXED>()
        .ok_or("Truncated MOT directory")?;
    let size = u32::from_be_bytes([fixed[0], fixed[1], fixed[2], fixed[3]]) & SIZE_MASK;
    if usize::try_from(size).ok() != Some(bytes.len()) {
        return Err("MOT directory size mismatch");
    }
    let count = u16::from_be_bytes([fixed[4], fixed[5]]);
    let extension = usize::from(u16::from_be_bytes([fixed[11], fixed[12]]));
    let mut rest = bytes
        .get(FIXED + extension..)
        .ok_or("Truncated MOT directory")?;
    let mut headers = BTreeMap::new();
    for _ in 0..count {
        let (id, entry) = rest
            .split_first_chunk::<2>()
            .ok_or("Truncated MOT directory entry")?;
        let length = Header::size(entry).ok_or("Truncated MOT directory entry")?;
        let (header, tail) = entry
            .split_at_checked(length)
            .ok_or("Truncated MOT directory entry")?;
        headers.insert(u16::from_be_bytes(*id), header.to_vec());
        rest = tail;
    }
    Ok(headers)
}
