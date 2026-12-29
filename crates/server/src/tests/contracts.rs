use std::path::{Path, PathBuf};

const EDITORS: [&str; 4] = [
    "mcp/canvas.rs",
    "rest/actions/retype.rs",
    "rest/presets.rs",
    "rest/workspaces.rs",
];

/// These draw or list the wires as they are. What a wire carries stays the resolver's to say.
const DRAWERS: [&str; 4] = ["faces.rs", "mcp/draw.rs", "mcp/layout.rs", "mcp/look.rs"];

const WALKERS: [&str; 10] = [
    ".lanes_of(",
    ".sources_of(",
    ".targets_of(",
    ".channels_of(",
    ".array_lanes(",
    ".array_wired_lanes(",
    ".array_of_processor(",
    ".array_of_lane(",
    ".steer_source(",
    ".position_source(",
];

const KIND_MATCHES: [&str; 14] = [
    "atlas.rs",
    "bearing_fix.rs",
    "calls/bindings.rs",
    "calls/tracker.rs",
    "df_fusion/worker.rs",
    "event_output/adif.rs",
    "event_output/tunnel.rs",
    "exchanges.rs",
    "fusion_routes.rs",
    "monitor.rs",
    "satellites.rs",
    "sky_maps.rs",
    "spectrometers.rs",
    "store.rs",
];

const MIGRATIONS: &str = "store/steps/";

const TEST_MODULE: &str = "#[cfg(test)]\nmod ";

fn test_modules(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut skipped = Vec::new();
    for path in entries.flatten().map(|entry| entry.path()) {
        let Ok(code) = std::fs::read_to_string(&path) else {
            continue;
        };
        let home = match path.file_stem().and_then(|stem| stem.to_str()) {
            Some("mod" | "lib") => dir.to_path_buf(),
            Some(stem) => dir.join(stem),
            None => continue,
        };
        for declared in code.split(TEST_MODULE).skip(1) {
            if let Some(name) = declared.split(';').next()
                && !name.contains(['{', '\n', ' '])
            {
                skipped.push(home.join(format!("{name}.rs")));
                skipped.push(home.join(name));
            }
        }
    }
    skipped
}

fn sources(dir: &Path, found: &mut Vec<PathBuf>, skipped: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    skipped.extend(test_modules(dir));
    for entry in entries.flatten() {
        let path = entry.path();
        if skipped.contains(&path) {
            continue;
        }
        if path.is_dir() {
            if path.file_name().is_some_and(|name| name != "tests") {
                sources(&path, found, skipped);
            }
        } else if path.extension().is_some_and(|ext| ext == "rs")
            && path.file_name().is_some_and(|name| name != "tests.rs")
        {
            found.push(path);
        }
    }
}

fn production(code: &str) -> &str {
    let mut from = 0;
    while let Some(at) = code[from..].find("#[cfg(test)]\nmod ") {
        let start = from + at;
        let line = code[start..].lines().nth(1).unwrap_or_default();
        if line.ends_with('{') {
            return &code[..start];
        }
        from = start + 1;
    }
    code
}

fn production_sources() -> Vec<(String, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&root, &mut files, &mut Vec::new());
    assert!(files.len() > 50, "the walk found the sources");
    files
        .into_iter()
        .map(|path| {
            let name = path
                .strip_prefix(&root)
                .map_or_default(|relative| relative.to_string_lossy().replace('\\', "/"));
            let code = std::fs::read_to_string(&path).unwrap_or_default();
            (name, production(&code).to_owned())
        })
        .collect()
}

#[test]
fn no_server_code_walks_the_graph_for_meaning() {
    let mut offenders = Vec::new();
    for (name, code) in production_sources() {
        for walker in WALKERS {
            if code.contains(walker) {
                offenders.push(format!("{name} calls {walker}"));
            }
        }
        let shown = EDITORS.contains(&name.as_str()) || DRAWERS.contains(&name.as_str());
        if !shown && code.contains(".edges") {
            offenders.push(format!("{name} reads .edges"));
        }
    }
    assert!(offenders.is_empty(), "{offenders:#?}");
}

const KIND_NAMES: [&str; 5] = [
    "DecoderEvent::of(",
    "DecoderEvent::tagged(",
    ".read::<",
    ".is::<",
    "EventKind::named(",
];

fn names_a_kind(code: &str) -> bool {
    KIND_NAMES.iter().any(|naming| code.contains(naming))
        || code
            .match_indices("EventKind::")
            .any(|(at, path)| code[at + path.len()..].starts_with(|c: char| c.is_ascii_uppercase()))
}

#[test]
fn only_typed_consumers_and_producers_name_an_event_kind() {
    let sources = production_sources();
    let naming = |name: &str| {
        sources
            .iter()
            .any(|(held, code)| held == name && names_a_kind(code))
    };
    let offenders: Vec<&str> = sources
        .iter()
        .map(|(name, _)| name.as_str())
        .filter(|name| naming(name) && !KIND_MATCHES.contains(name))
        .collect();
    assert!(offenders.is_empty(), "{offenders:#?}");
    let stale: Vec<&str> = KIND_MATCHES
        .into_iter()
        .filter(|name| !naming(name))
        .collect();
    assert!(stale.is_empty(), "no longer name a kind: {stale:#?}");
}

#[test]
fn test_only_modules_are_not_production() {
    let names: Vec<String> = production_sources()
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert!(names.iter().any(|name| name == "df_fusion/mod.rs"));
    assert!(!names.iter().any(|name| name.starts_with("df_fusion/drive")));
}

#[test]
fn no_server_code_keys_meaning_on_a_kind_or_a_port_name() {
    let offenders: Vec<String> = production_sources()
        .into_iter()
        .filter(|(name, _)| !name.starts_with(MIGRATIONS))
        .flat_map(|(name, code)| {
            ["kind == NodeKind::", "port_stream("]
                .into_iter()
                .filter(move |pattern| code.contains(pattern))
                .map(move |pattern| format!("{name} uses {pattern}"))
                .collect::<Vec<_>>()
        })
        .collect();
    assert!(offenders.is_empty(), "{offenders:#?}");
}
