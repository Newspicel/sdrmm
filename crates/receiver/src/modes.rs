use sdrmm_wire::{ChannelDescriptor, DecoderFamily};

/// One decoder, as the registry lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct Mode {
    pub type_id: String,
    pub name: String,
    pub family: String,
}

impl From<&ChannelDescriptor> for Mode {
    fn from(descriptor: &ChannelDescriptor) -> Self {
        Self {
            type_id: descriptor.type_id.clone(),
            name: descriptor.name.clone(),
            family: descriptor.family.title(),
        }
    }
}

/// The order groups show in: voice first, the rest by how often one tunes them.
const FAMILY_ORDER: [DecoderFamily; 10] = [
    DecoderFamily::ANALOG_VOICE,
    DecoderFamily::DIGITAL_VOICE,
    DecoderFamily::BROADCAST,
    DecoderFamily::AVIATION,
    DecoderFamily::MARINE,
    DecoderFamily::AMATEUR,
    DecoderFamily::PAGING,
    DecoderFamily::WEATHER,
    DecoderFamily::VIDEO,
    DecoderFamily::UTILITY,
];

fn rank(descriptor: &ChannelDescriptor) -> usize {
    FAMILY_ORDER
        .iter()
        .position(|family| *family == descriptor.family)
        .unwrap_or(FAMILY_ORDER.len())
}

/// Every decoder installed, grouped by family, registry order within a group.
#[must_use]
pub fn modes() -> Vec<Mode> {
    descriptors().iter().map(Mode::from).collect()
}

/// The group titles, in the order [`modes`] lists them.
#[must_use]
pub fn families() -> Vec<String> {
    let mut titles: Vec<String> = Vec::new();
    for mode in modes() {
        if !titles.contains(&mode.family) {
            titles.push(mode.family);
        }
    }
    titles
}

/// The decoders of the group titled `family`.
#[must_use]
pub fn in_family(family: &str) -> Vec<Mode> {
    modes()
        .into_iter()
        .filter(|mode| mode.family == family)
        .collect()
}

/// The registry entry of a decoder.
#[must_use]
pub fn descriptor(type_id: &str) -> Option<ChannelDescriptor> {
    sdrmm_engine::channel_types()
        .into_iter()
        .find(|descriptor| descriptor.type_id == type_id)
}

/// The decoder a receiver starts on: the first voice mode.
#[must_use]
pub fn first() -> Option<Mode> {
    modes().into_iter().next()
}

fn descriptors() -> Vec<ChannelDescriptor> {
    let mut all = sdrmm_engine::channel_types();
    all.sort_by_key(rank);
    all
}

/// The decoder `steps` places after `type_id` within its group, wrapping.
#[must_use]
pub fn cycle(type_id: &str, steps: isize) -> Option<Mode> {
    let family = modes()
        .into_iter()
        .find(|mode| mode.type_id == type_id)?
        .family;
    let group = in_family(&family);
    let at = group.iter().position(|mode| mode.type_id == type_id)?;
    let len = isize::try_from(group.len()).ok()?;
    let next = usize::try_from((isize::try_from(at).ok()? + steps).rem_euclid(len.max(1))).ok()?;
    group.get(next).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn install() {
        sdrmm_channels::builtin::install();
    }

    #[test]
    fn lists_every_decoder_grouped() {
        install();
        let all = modes();
        assert_eq!(all.len(), sdrmm_engine::channel_types().len());
        assert_eq!(all[0].family, DecoderFamily::ANALOG_VOICE.title());
        let families = families();
        let order: Vec<usize> = all
            .iter()
            .map(|mode| {
                families
                    .iter()
                    .position(|family| *family == mode.family)
                    .unwrap()
            })
            .collect();
        assert!(order.is_sorted(), "{order:?}");
    }

    #[test]
    fn cycling_stays_in_the_group() {
        install();
        let first = first().unwrap();
        let group = in_family(&first.family);
        assert_eq!(cycle(&first.type_id, -1).as_ref(), group.last());
        let len = isize::try_from(group.len()).unwrap();
        assert_eq!(cycle(&first.type_id, len).as_ref(), group.first());
    }
}
