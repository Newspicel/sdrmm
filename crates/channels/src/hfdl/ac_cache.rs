use sdrmm_dsp::Pending;

/// Seconds of signal a logon is trusted for.
const DEFAULT_TTL_S: f64 = 3_600.0;
const MAX_AIRCRAFT: usize = 512;

/// An aircraft ID and the ground station that assigned it, since each station numbers its own.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Assigned {
    gs_id: u8,
    ac_id: u8,
}

/// The ICAO address behind each assigned aircraft ID, aged on stream time.
pub struct AcCache {
    map: Pending<Assigned, String, f64>,
}

impl AcCache {
    pub fn new() -> Self {
        Self::with_ttl(DEFAULT_TTL_S)
    }

    pub fn with_ttl(ttl_s: f64) -> Self {
        Self {
            map: Pending::idle(MAX_AIRCRAFT, ttl_s),
        }
    }

    /// Learns a logon at `now` seconds of signal. A mapping that ages or is pushed out is no loss:
    /// the aircraft's next logon brings it back.
    pub fn insert(&mut self, gs_id: u8, ac_id: u8, icao: &str, now: f64) {
        self.remove_by_icao(icao);
        let assigned = Assigned { gs_id, ac_id };
        let mut held = self.map.entry(assigned, now, String::new, |_, _, _| {});
        icao.clone_into(&mut held);
    }

    pub fn lookup(&self, gs_id: u8, ac_id: u8, now: f64) -> Option<&str> {
        self.map
            .peek(&Assigned { gs_id, ac_id }, now)
            .map(String::as_str)
    }

    pub fn remove_by_icao(&mut self, icao: &str) {
        while self.map.take_where(|_, held| held == icao).is_some() {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_and_lookup() {
        let mut cache = AcCache::new();
        cache.insert(4, 0xC7, "040087", 0.0);
        assert_eq!(cache.lookup(4, 0xC7, 0.0), Some("040087"));
        assert_eq!(cache.lookup(4, 0x01, 0.0), None);
    }

    #[test]
    fn each_ground_station_keeps_its_own_ids() {
        let mut cache = AcCache::new();
        cache.insert(4, 0x42, "040087", 0.0);
        cache.insert(7, 0x42, "04C11B", 1.0);
        assert_eq!(cache.lookup(4, 0x42, 2.0), Some("040087"));
        assert_eq!(cache.lookup(7, 0x42, 2.0), Some("04C11B"));
        assert_eq!(cache.lookup(3, 0x42, 2.0), None);
    }

    #[test]
    fn remove_by_icao_clears_entry() {
        let mut cache = AcCache::new();
        cache.insert(4, 0xC7, "040087", 0.0);
        cache.remove_by_icao("040087");
        assert_eq!(cache.lookup(4, 0xC7, 0.0), None);
        assert!(cache.map.is_empty());
    }

    #[test]
    fn relogon_under_new_id_drops_old_mapping() {
        let mut cache = AcCache::new();
        cache.insert(4, 0x10, "04C11B", 0.0);
        cache.insert(4, 0x20, "04C11B", 1.0);
        assert_eq!(cache.lookup(4, 0x20, 1.0), Some("04C11B"));
        assert_eq!(cache.lookup(4, 0x10, 1.0), None);
        assert_eq!(cache.map.len(), 1);
    }

    #[test]
    fn entries_expire_after_ttl_of_stream_time() {
        let mut cache = AcCache::with_ttl(10.0);
        cache.insert(4, 0xC7, "040087", 0.0);
        assert_eq!(cache.lookup(4, 0xC7, 10.0), Some("040087"));
        assert_eq!(cache.lookup(4, 0xC7, 10.5), None);
        cache.insert(4, 0x01, "04C11B", 10.5);
        assert_eq!(cache.map.len(), 1, "the aged entry is gone");
    }
}
