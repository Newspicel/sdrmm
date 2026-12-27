use std::collections::{HashMap, HashSet};

use super::{
    super::{PatchEdge, PortDirection, PortType},
    Net,
    feeds::passes,
};

/// The nodes a signal may pass through between its source and its sink.
pub(super) const MAX_PASS_DEPTH: usize = 16;

/// The paths that may end at one sink or leave one source through nodes that pass them on.
/// Filters in layers multiply paths, and the resolver follows each of them.
pub(super) const MAX_PATHS: usize = 1024;

/// Whether the wire `net` kept last puts more nodes in a row, or more paths on a node, than
/// the resolver follows.
pub(super) fn crowded<'n>(net: &'n Net<'_>, edge: &'n PatchEdge, port_type: PortType) -> bool {
    let from = edge.from.node.as_str();
    let to = edge.to.node.as_str();
    if !passes(net, from, port_type) && !passes(net, to, port_type) {
        return false;
    }
    let mut up = Walk::new(net, port_type, Toward::Sources);
    let mut down = Walk::new(net, port_type, Toward::Sinks);
    up.beyond(from).passes + down.beyond(to).passes > MAX_PASS_DEPTH
        || down.span(to).any(|node| up.paths(node).count > MAX_PATHS)
        || up.span(from).any(|node| down.paths(node).count > MAX_PATHS)
}

#[derive(Clone, Copy)]
enum Toward {
    Sources,
    Sinks,
}

#[derive(Clone, Copy, Default)]
struct Paths {
    count: usize,
    passes: usize,
}

struct Walk<'n, 'a> {
    net: &'n Net<'a>,
    port_type: PortType,
    toward: Toward,
    known: HashMap<&'n str, Paths>,
}

impl<'n, 'a> Walk<'n, 'a> {
    fn new(net: &'n Net<'a>, port_type: PortType, toward: Toward) -> Self {
        Self {
            net,
            port_type,
            toward,
            known: HashMap::new(),
        }
    }

    /// What lies past `node`, each node worked out once. A loop of transmit arrays adds
    /// nothing the second time round.
    fn paths(&mut self, node: &'n str) -> Paths {
        if let Some(known) = self.known.get(node) {
            return *known;
        }
        self.known.insert(node, Paths::default());
        let mut all = Paths::default();
        for next in self.next(node) {
            let beyond = self.beyond(next);
            all.count = all.count.saturating_add(beyond.count).saturating_add(1);
            all.passes = all.passes.max(beyond.passes);
        }
        self.known.insert(node, all);
        all
    }

    fn beyond(&mut self, node: &'n str) -> Paths {
        if !passes(self.net, node, self.port_type) {
            return Paths::default();
        }
        let paths = self.paths(node);
        Paths {
            passes: paths.passes + 1,
            ..paths
        }
    }

    fn next(&self, node: &str) -> Vec<&'n str> {
        let net = self.net;
        let wires = match self.toward {
            Toward::Sources => net.wires_into(node),
            Toward::Sinks => net.wires_from(node),
        };
        wires
            .iter()
            .filter(|edge| {
                net.spec(&edge.from, PortDirection::Out)
                    .is_some_and(|out| out.port_type == self.port_type)
            })
            .map(|edge| match self.toward {
                Toward::Sources => edge.from.node.as_str(),
                Toward::Sinks => edge.to.node.as_str(),
            })
            .collect()
    }

    /// `start` and every node past it, as far as the signal is passed on.
    fn span(&self, start: &'n str) -> impl Iterator<Item = &'n str> + use<'n, 'a> {
        let mut seen = HashSet::from([start]);
        let mut found = vec![start];
        let mut at = 0;
        while let Some(node) = found.get(at).copied() {
            at += 1;
            if passes(self.net, node, self.port_type) {
                found.extend(
                    self.next(node)
                        .into_iter()
                        .filter(|next| seen.insert(*next)),
                );
            }
        }
        found.into_iter()
    }
}
