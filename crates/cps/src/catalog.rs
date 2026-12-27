use std::collections::HashMap;

use sdrmm_wire::cps::Codeplug;

#[derive(Clone, Debug, Default)]
pub struct NameList {
    names: Vec<String>,
    index: HashMap<String, u32>,
}

impl NameList {
    #[must_use]
    pub fn new<'a>(names: impl IntoIterator<Item = &'a str>) -> Self {
        let names: Vec<String> = names.into_iter().map(str::to_owned).collect();
        let index = names
            .iter()
            .enumerate()
            .filter_map(|(position, name)| {
                u32::try_from(position).ok().map(|at| (name.clone(), at))
            })
            .collect();
        Self { names, index }
    }

    #[must_use]
    pub fn index_of(&self, name: &str) -> Option<u32> {
        self.index.get(name).copied()
    }

    #[must_use]
    pub fn name_at(&self, index: u32) -> Option<&str> {
        usize::try_from(index)
            .ok()
            .and_then(|position| self.names.get(position))
            .map(String::as_str)
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.names.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }
}

/// Names by the slot number a radio stores, which gaps keep apart from list positions.
#[derive(Clone, Debug, Default)]
pub struct SlotNames(Vec<Option<String>>);

impl SlotNames {
    pub fn remember(&mut self, slot: usize, name: &str) {
        if self.0.len() <= slot {
            self.0.resize(slot + 1, None);
        }
        self.0[slot] = Some(name.to_owned());
    }

    #[must_use]
    pub fn name(&self, slot: usize) -> Option<String> {
        self.0.get(slot).cloned().flatten()
    }

    /// An empty slot gets a name no entry has, so `fit` reports the lost link.
    #[must_use]
    pub fn link(&self, slot: usize, kind: &str) -> String {
        self.name(slot)
            .unwrap_or_else(|| format!("Missing {kind} {}", slot.saturating_add(1)))
    }
}

#[derive(Clone, Debug, Default)]
pub struct Catalog {
    pub contacts: NameList,
    pub group_lists: NameList,
    pub scan_lists: NameList,
    pub radio_ids: NameList,
    pub channels: NameList,
    pub zones: NameList,
}

impl Catalog {
    #[must_use]
    pub fn of(codeplug: &Codeplug) -> Self {
        Self {
            contacts: NameList::new(codeplug.contacts.iter().map(|item| item.name.as_str())),
            group_lists: NameList::new(codeplug.group_lists.iter().map(|item| item.name.as_str())),
            scan_lists: NameList::new(codeplug.scan_lists.iter().map(|item| item.name.as_str())),
            radio_ids: NameList::new(codeplug.radio_ids.iter().map(|item| item.name.as_str())),
            channels: NameList::new(codeplug.channels.iter().map(|item| item.name.as_str())),
            zones: NameList::new(codeplug.zones.iter().map(|item| item.name.as_str())),
        }
    }
}

/// Cuts to `max` UTF-16 units, the length a radio counts; one Latin-1 byte is one unit too.
#[must_use]
pub fn shorten(name: &str, max: usize) -> &str {
    let mut units = 0;
    name.char_indices()
        .find_map(|(at, c)| {
            units += c.len_utf16();
            (units > max).then_some(at)
        })
        .and_then(|end| name.get(..end))
        .map_or(name, str::trim_end)
}

#[derive(Debug, Default)]
pub struct UniqueNames {
    seen: HashMap<String, u32>,
}

impl UniqueNames {
    pub fn claim(&mut self, wanted: &str, fallback: &str, max: usize) -> String {
        let base = shorten(if wanted.is_empty() { fallback } else { wanted }, max);
        let mut count = self.seen.get(base).copied().unwrap_or(0);
        loop {
            count += 1;
            let candidate = if count == 1 {
                base.to_owned()
            } else {
                let suffix = format!(" ({count})");
                let room = max.saturating_sub(suffix.len());
                format!("{}{suffix}", shorten(base, room))
            };
            if !self.seen.contains_key(&candidate) {
                self.seen.insert(base.to_owned(), count);
                self.seen.entry(candidate.clone()).or_insert(1);
                return candidate;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_list_maps_both_ways() {
        let list = NameList::new(["Local", "Repeater"]);
        assert_eq!(list.index_of("Repeater"), Some(1));
        assert_eq!(list.name_at(0), Some("Local"));
        assert_eq!(list.name_at(9), None);
        assert_eq!(list.index_of("missing"), None);
    }

    #[test]
    fn slot_names_keep_gaps() {
        let mut names = SlotNames::default();
        names.remember(2, "C");
        assert_eq!(names.name(2).as_deref(), Some("C"));
        assert_eq!(names.name(0), None);
        assert_eq!(names.name(9), None);
        assert_eq!(names.link(2, "contact"), "C");
        assert_eq!(names.link(0, "contact"), "Missing contact 1");
    }

    #[test]
    fn duplicate_names_are_made_unique_so_references_stay_resolvable() {
        let mut names = UniqueNames::default();
        assert_eq!(names.claim("Local", "Channel", 16), "Local");
        assert_eq!(names.claim("Local", "Channel", 16), "Local (2)");
        assert_eq!(names.claim("", "Channel", 16), "Channel");
        assert_eq!(names.claim("", "Channel", 16), "Channel (2)");
    }

    #[test]
    fn a_generated_name_never_repeats_one_already_handed_out() {
        let mut names = UniqueNames::default();
        assert_eq!(names.claim("Local (2)", "Channel", 16), "Local (2)");
        assert_eq!(names.claim("Local", "Channel", 16), "Local");
        assert_eq!(names.claim("Local", "Channel", 16), "Local (3)");
        assert_eq!(names.claim("Local (2)", "Channel", 16), "Local (2) (2)");
        assert_eq!(names.claim("Local", "Channel", 16), "Local (4)");
    }

    #[test]
    fn a_suffix_stays_within_the_limit_as_the_counter_grows() {
        let mut names = UniqueNames::default();
        let claimed: Vec<String> = (0..12)
            .map(|_| names.claim("Vienna repeater 70cm", "Channel", 16))
            .collect();
        assert_eq!(claimed[0], "Vienna repeater");
        assert_eq!(claimed[1], "Vienna repea (2)");
        assert_eq!(claimed[11], "Vienna repe (12)");
        let distinct: std::collections::HashSet<_> = claimed.iter().collect();
        assert_eq!(distinct.len(), claimed.len());
    }

    #[test]
    fn length_counts_the_units_a_radio_stores() {
        assert_eq!(shorten("Grüße", 5), "Grüße");
        assert_eq!(shorten("AB\u{1f4fb}", 3), "AB");
        assert_eq!(shorten("AB\u{1f4fb}", 4), "AB\u{1f4fb}");
    }
}
