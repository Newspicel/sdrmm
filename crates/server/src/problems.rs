use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Display,
    sync::{Mutex, MutexGuard, PoisonError},
};

use sdrmm_engine::Engine;
use sdrmm_wire::{NodeProblem, ProblemSource, ServerEvent};

type Held = BTreeMap<(String, ProblemSource), Vec<String>>;

/// What one pass of a part could not do, node by node. The part that settles them names the
/// source they land under, so a pass cannot post under another part's name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Refusals {
    found: BTreeSet<(String, String)>,
    scope: Option<BTreeSet<String>>,
}

impl Refusals {
    /// Refusals of a pass that speaks for `nodes` alone: what its part said before about any
    /// other node stands.
    pub(crate) fn over(nodes: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            found: BTreeSet::new(),
            scope: Some(nodes.into_iter().map(Into::into).collect()),
        }
    }

    pub(crate) fn refuse(&mut self, node: &str, text: impl Into<String>) {
        self.found.insert((node.to_owned(), text.into()));
    }

    /// Refuses every node in `nodes` with the error of `result`, or gives its value back.
    pub(crate) fn outcome<T, E: Display>(
        &mut self,
        nodes: impl IntoIterator<Item = impl AsRef<str>>,
        result: Result<T, E>,
    ) -> Option<T> {
        match result {
            Ok(value) => Some(value),
            Err(error) => {
                let text = error.to_string();
                for node in nodes {
                    self.refuse(node.as_ref(), text.clone());
                }
                None
            }
        }
    }

    pub(crate) fn refuses(&self, node: &str) -> bool {
        self.of(node).is_some()
    }

    /// The first refusal of `node`, if any.
    pub(crate) fn of(&self, node: &str) -> Option<&str> {
        self.iter()
            .find(|(refused, _)| *refused == node)
            .map(|(_, text)| text)
    }

    /// Each refusal as node and text, sorted.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.found
            .iter()
            .map(|(node, text)| (node.as_str(), text.as_str()))
    }

    pub(crate) fn len(&self) -> usize {
        self.found.len()
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.found.is_empty()
    }

    fn speaks_for(&self, node: &str) -> bool {
        self.scope.as_ref().is_none_or(|scope| scope.contains(node)) || self.refuses(node)
    }
}

/// Problems found outside a pass, such as by the resolver, keep their text; the part that
/// settles them names their source.
impl FromIterator<NodeProblem> for Refusals {
    fn from_iter<I: IntoIterator<Item = NodeProblem>>(problems: I) -> Self {
        let mut refusals = Self::default();
        for problem in problems {
            refusals.refuse(&problem.node, problem.text);
        }
        refusals
    }
}

#[derive(Default)]
pub(crate) struct ProblemBoard {
    held: Mutex<Held>,
}

impl ProblemBoard {
    /// Runs one pass of the part that owns `source`. What it refuses replaces what that part
    /// said before, so a refusal clears once a pass stops making it, and a pass that changes
    /// nothing announces nothing.
    pub(crate) fn pass<T>(
        &self,
        engine: &Engine,
        source: ProblemSource,
        run: impl FnOnce(&mut Refusals) -> T,
    ) -> T {
        let mut refusals = Refusals::default();
        let out = run(&mut refusals);
        self.settle(engine, source, &refusals);
        out
    }

    /// Takes `refusals` as everything the part that owns `source` says about the nodes it
    /// speaks for.
    pub(crate) fn settle(&self, engine: &Engine, source: ProblemSource, refusals: &Refusals) {
        let changed = {
            let mut held = self.lock();
            let mut fresh: Held = BTreeMap::new();
            for (node, text) in refusals.iter() {
                fresh
                    .entry((node.to_owned(), source))
                    .or_default()
                    .push(text.to_owned());
            }
            let stale: Vec<(String, ProblemSource)> = held
                .keys()
                .filter(|(node, held_source)| {
                    *held_source == source
                        && refusals.speaks_for(node)
                        && !fresh.contains_key(&(node.clone(), source))
                })
                .cloned()
                .collect();
            let mut changed = !stale.is_empty();
            for key in stale {
                held.remove(&key);
            }
            for (key, texts) in fresh {
                let before = held.get(&key);
                if before == Some(&texts) {
                    continue;
                }
                tell(&key, &texts, before);
                held.insert(key, texts);
                changed = true;
            }
            changed
        };
        if changed {
            self.announce(engine);
        }
    }

    /// Puts what a watcher of one node finds on it, outside any pass.
    pub(crate) fn set(
        &self,
        engine: &Engine,
        source: ProblemSource,
        node: &str,
        texts: Vec<String>,
    ) {
        let changed = {
            let mut held = self.lock();
            let key = (node.to_owned(), source);
            let changed = held
                .get(&key)
                .map_or(!texts.is_empty(), |before| *before != texts);
            if texts.is_empty() {
                held.remove(&key);
            } else {
                held.insert(key, texts);
            }
            changed
        };
        if changed {
            self.announce(engine);
        }
    }

    pub(crate) fn retain(&self, engine: &Engine, keep: impl Fn(&str, ProblemSource) -> bool) {
        let changed = {
            let mut held = self.lock();
            let before = held.len();
            held.retain(|(node, source), _| keep(node, *source));
            held.len() != before
        };
        if changed {
            self.announce(engine);
        }
    }

    pub(crate) fn all(&self) -> Vec<NodeProblem> {
        self.lock()
            .iter()
            .flat_map(|((node, source), texts)| {
                texts.iter().map(move |text| NodeProblem {
                    node: node.clone(),
                    source: *source,
                    text: text.clone(),
                })
            })
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn of(&self, node: &str) -> Vec<String> {
        self.lock()
            .iter()
            .filter(|((held, _), _)| held == node)
            .flat_map(|(_, texts)| texts.iter().cloned())
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn from(&self, source: ProblemSource) -> Vec<(String, String)> {
        self.all()
            .into_iter()
            .filter(|problem| problem.source == source)
            .map(|problem| (problem.node, problem.text))
            .collect()
    }

    fn announce(&self, engine: &Engine) {
        engine.emit_event(ServerEvent::NodeProblems {
            problems: self.all(),
        });
    }

    fn lock(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Logs each refusal a node did not carry before, once.
fn tell((node, source): &(String, ProblemSource), texts: &[String], before: Option<&Vec<String>>) {
    for text in texts
        .iter()
        .filter(|text| before.is_none_or(|held| !held.contains(text)))
    {
        tracing::warn!(node, ?source, text, "node refused");
    }
}

#[cfg(test)]
mod tests;
