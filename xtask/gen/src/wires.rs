use std::fmt::Write as _;

use sdrmm_wire::{
    EventKind, KindSet, Multi, NodeCategory, NodeTypeInfo, PatchCatalog, Payload, Picks,
    PortDirection, PortRepeat, PortSpec, ProcessorType,
};

const LISTED_KINDS: usize = 6;

pub(crate) fn page(catalog: &PatchCatalog) -> String {
    let mut out = String::from(
        "---\n\
         title: Wires and what they carry\n\
         description: Every port type, event kind, node, and array processor contract generated from the server catalog.\n\
         ---\n\n\
         Every port has a type and a contract. A wire joins an output to an input of the same \
         type, and the server refuses one the contract does not allow. This page is generated \
         by `cargo xtask codegen` from the node catalog.\n",
    );
    port_types(&mut out, catalog);
    event_kinds(&mut out, catalog);
    for category in [
        NodeCategory::Source,
        NodeCategory::Channel,
        NodeCategory::Encoder,
        NodeCategory::Tool,
        NodeCategory::Output,
    ] {
        nodes(&mut out, catalog, category);
    }
    processors(&mut out, catalog);
    out
}

fn processors(out: &mut String, catalog: &PatchCatalog) {
    out.push_str(
        "\n## Processors\n\nWhat a Processor node runs, and the ports each type gives it.\n",
    );
    for kind in &catalog.processors {
        processor_section(out, kind);
    }
}

fn processor_section(out: &mut String, kind: &ProcessorType) {
    let _ = write!(out, "\n### {}\n\n{}\n", kind.name, kind.summary);
    port_table(out, &kind.port_specs());
}

fn port_types(out: &mut String, catalog: &PatchCatalog) {
    out.push_str("\n## Port types\n\n| Type | Carries |\n|---|---|\n");
    for info in &catalog.port_types {
        let _ = writeln!(
            out,
            "| {} | {} |",
            info.name,
            info.note.as_deref().unwrap_or("")
        );
    }
}

fn event_kinds(out: &mut String, catalog: &PatchCatalog) {
    out.push_str("\n## Event kinds\n\n| Kind | Name | Shows as | Facts |\n|---|---|---|---|\n");
    for entry in &catalog.event_kinds {
        let caps: Vec<String> = entry.caps.iter().map(snake).collect();
        let _ = writeln!(
            out,
            "| `{}` | {} | {} | {} |",
            entry.kind.as_str(),
            entry.name,
            entry.noun,
            caps.join(", ")
        );
    }
}

fn nodes(out: &mut String, catalog: &PatchCatalog, category: NodeCategory) {
    let _ = write!(out, "\n## {}\n", heading(category));
    for node in catalog
        .nodes
        .iter()
        .filter(|node| node.category == category)
    {
        node_section(out, node);
    }
}

const fn heading(category: NodeCategory) -> &'static str {
    match category {
        NodeCategory::Source => "Sources",
        NodeCategory::Channel => "Channels",
        NodeCategory::Encoder => "Encoders",
        NodeCategory::Tool => "Tools",
        NodeCategory::Output => "Outputs",
    }
}

fn node_section(out: &mut String, node: &NodeTypeInfo) {
    let _ = write!(out, "\n### {}\n\n{}\n", node.name, node.summary);
    match node.picks {
        Some(Picks::Decoder) => out.push_str("\nPorts follow the decoder the node runs.\n"),
        Some(Picks::Processor) => out.push_str("\nPorts follow the processor the node runs.\n"),
        _ => {}
    }
    port_table(out, &node.ports);
}

fn port_table(out: &mut String, ports: &[PortSpec]) {
    if ports.is_empty() {
        return;
    }
    out.push_str("\n| Port | Way | Type | Carries | Wires |\n|---|---|---|---|---|\n");
    for port in ports {
        let _ = writeln!(
            out,
            "| `{}` | {} | {} | {} | {} |",
            port.name,
            way(port.direction),
            port.port_type.name(),
            carries(port),
            wires(port)
        );
    }
}

const fn way(direction: PortDirection) -> &'static str {
    match direction {
        PortDirection::In => "in",
        PortDirection::Out => "out",
    }
}

fn carries(port: &PortSpec) -> String {
    match &port.payload {
        Payload::Iq { origins } => listed(origins.iter().map(snake)),
        Payload::Audio { origins } => listed(origins.iter().map(snake)),
        Payload::Baseband { origins } => listed(origins.iter().map(snake)),
        Payload::Events { kinds } => kinds_of(kinds),
        Payload::Control { verbs } => listed(verbs.iter().map(snake)),
        Payload::Video
        | Payload::Position
        | Payload::Array
        | Payload::Bearing
        | Payload::Pointing
        | Payload::Transmit => port.port_type.note().unwrap_or_default().to_owned(),
    }
}

fn kinds_of(kinds: &KindSet) -> String {
    if *kinds == KindSet::all() {
        return "any kind".to_owned();
    }
    if kinds.len() > LISTED_KINDS {
        return format!("{} kinds", kinds.len());
    }
    listed(kinds.iter().map(EventKind::name))
}

fn wires(port: &PortSpec) -> String {
    let count = match port.multi {
        Multi::One => "one",
        Multi::Many => "many",
        Multi::ManyLanes => "many lanes",
    };
    let repeat = match port.repeat {
        PortRepeat::Once => "",
        PortRepeat::PerRxStream => ", one per lane",
        PortRepeat::PerTxStream => ", one per transmit lane",
        PortRepeat::PerLane => ", one per array lane",
    };
    let keeps = if port.keeps.is_empty() {
        String::new()
    } else {
        format!(", keeps {}", listed(port.keeps.iter().map(snake)))
    };
    let note = port
        .note
        .as_deref()
        .map_or_else(String::new, |note| format!(". {note}"));
    format!("{count}{repeat}{keeps}{note}")
}

fn listed<T: AsRef<str>>(items: impl Iterator<Item = T>) -> String {
    items
        .map(|item| item.as_ref().to_owned())
        .collect::<Vec<_>>()
        .join(", ")
}

fn snake<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|json| json.as_str().map(|text| text.replace('_', " ")))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_port_and_port_type_says_what_it_carries() {
        sdrmm_channels::builtin::install();
        sdrmm_array::builtin::install();
        let catalog = PatchCatalog::build();
        for info in &catalog.port_types {
            assert!(info.note.is_some(), "{} has no note", info.name);
        }
        for node in &catalog.nodes {
            for port in &node.ports {
                assert!(
                    !carries(port).is_empty(),
                    "{} {} carries nothing",
                    node.name,
                    port.name
                );
            }
        }
    }

    #[test]
    fn the_page_names_every_node_port_type_and_kind() {
        sdrmm_channels::builtin::install();
        sdrmm_array::builtin::install();
        let catalog = PatchCatalog::build();
        let page = page(&catalog);
        for node in &catalog.nodes {
            assert!(
                page.contains(&format!("### {}\n", node.name)),
                "{}",
                node.name
            );
        }
        for info in &catalog.port_types {
            assert!(
                page.contains(&format!("| {} |", info.name)),
                "{}",
                info.name
            );
        }
        for entry in &catalog.event_kinds {
            assert!(page.contains(&format!("`{}`", entry.kind.as_str())));
        }
        assert!(!page.contains('\u{2014}'), "no em dash");
        assert!(
            page.contains("keeps history, records, clips"),
            "the decoder log keeps clips"
        );
    }
}
