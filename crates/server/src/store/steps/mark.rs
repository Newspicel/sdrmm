use std::sync::{Arc, Mutex, PoisonError};

use sdrmm_decoder::Registry;
use sdrmm_wire::{
    ChannelDescriptor, EventCatalog, EventKindEntry, FeedEntry, ProcessorType,
    WORKSPACE_SNAPSHOT_VERSION,
};
use serde::Serialize;
use sha2::{Digest, Sha256};

/// A digest of everything the steps read besides the row: their names and the decoders,
/// processors and event kinds installed now. A decoder loaded while the server runs counts
/// by its build too, since a new build may shape settings otherwise under the same
/// descriptor. A row stamped with the mark of now is one the steps leave as it is, so a read
/// may skip them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::store) struct Mark(String);

impl Mark {
    pub(in crate::store) fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Serialize)]
struct Inputs<'a> {
    version: u32,
    steps: &'a [&'static str],
    decoders: &'a [ChannelDescriptor],
    builds: &'a [(&'a str, &'a str)],
    processors: &'a [ProcessorType],
    kinds: &'a [EventKindEntry],
    feeds: &'a [FeedEntry],
}

/// The registries a mark was taken from. Each install swaps in a new one, so holding them keeps
/// the comparison by identity sound.
struct Taken {
    decoders: Arc<Registry>,
    processors: Arc<Vec<ProcessorType>>,
    kinds: Arc<EventCatalog>,
    mark: Mark,
}

impl Taken {
    fn installed() -> Self {
        Self {
            decoders: sdrmm_decoder::registry(),
            processors: sdrmm_wire::processor_types(),
            kinds: sdrmm_wire::catalog(),
            mark: Mark(String::new()),
        }
    }

    fn same_registries(&self, now: &Self) -> bool {
        Arc::ptr_eq(&self.decoders, &now.decoders)
            && Arc::ptr_eq(&self.processors, &now.processors)
            && Arc::ptr_eq(&self.kinds, &now.kinds)
    }

    fn digested(&self, steps: &[&'static str]) -> Result<Mark, serde_json::Error> {
        digest(&Inputs {
            version: WORKSPACE_SNAPSHOT_VERSION,
            steps,
            decoders: &self.decoders.descriptors(),
            builds: &self.decoders.builds(),
            processors: &self.processors,
            kinds: &self.kinds.entries(),
            feeds: &self.kinds.feed_entries(),
        })
    }
}

static TAKEN: Mutex<Option<Taken>> = Mutex::new(None);

/// The mark of the steps over the registries installed now, digested once per install.
pub(in crate::store) fn now() -> Result<Mark, serde_json::Error> {
    super::install_built_ins();
    let mut now = Taken::installed();
    let mut taken = TAKEN.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(taken) = taken.as_ref().filter(|taken| taken.same_registries(&now)) {
        return Ok(taken.mark.clone());
    }
    now.mark = now.digested(&super::names())?;
    let mark = now.mark.clone();
    *taken = Some(now);
    Ok(mark)
}

/// The mark a build whose steps went by `steps` left.
#[cfg(test)]
pub(super) fn under(steps: &[&'static str]) -> Mark {
    super::install_built_ins();
    Taken::installed().digested(steps).expect("digests")
}

fn digest(inputs: &Inputs<'_>) -> Result<Mark, serde_json::Error> {
    let bytes = serde_json::to_vec(inputs)?;
    Ok(Mark(sdrmm_wire::phone::hex(&Sha256::digest(bytes))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mark_of(steps: &[&'static str], decoders: &[ChannelDescriptor]) -> Mark {
        built(steps, decoders, &[])
    }

    fn built(
        steps: &[&'static str],
        decoders: &[ChannelDescriptor],
        builds: &[(&str, &str)],
    ) -> Mark {
        digest(&Inputs {
            version: WORKSPACE_SNAPSHOT_VERSION,
            steps,
            decoders,
            builds,
            processors: &[],
            kinds: &[],
            feeds: &[],
        })
        .expect("digests")
    }

    #[test]
    fn the_mark_follows_the_step_names_and_the_decoders() {
        let decoders = sdrmm_decoder::descriptors();
        let base = mark_of(&["a", "b"], &decoders);
        assert_eq!(base, mark_of(&["a", "b"], &decoders));
        assert_ne!(base, mark_of(&["a", "b", "c"], &decoders));
        let mut quieter = decoders;
        let first = quieter.first_mut().expect("a decoder");
        first.has_audio = !first.has_audio;
        assert_ne!(base, mark_of(&["a", "b"], &quieter));
    }

    #[test]
    fn the_mark_follows_the_build_of_a_decoder_under_one_descriptor() {
        let decoders = sdrmm_decoder::descriptors();
        let first = built(&["a"], &decoders, &[("probe", "one")]);
        assert_eq!(first, built(&["a"], &decoders, &[("probe", "one")]));
        assert_ne!(first, built(&["a"], &decoders, &[("probe", "two")]));
        assert_ne!(first, mark_of(&["a"], &decoders));
    }

    #[test]
    fn the_mark_of_now_names_every_step() {
        let decoders = sdrmm_decoder::descriptors();
        assert_eq!(now().expect("mark"), now().expect("mark again"));
        assert_ne!(
            now().expect("mark"),
            mark_of(&super::super::names()[1..], &decoders)
        );
    }
}
