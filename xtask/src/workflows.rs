use std::path::{Path, PathBuf};

use syn::Item;

use super::{root, sources};

const WORKFLOWS: &str = ".github/workflows";
const CI: &str = ".github/workflows/ci.yml";
const NIGHTLY: &str = ".github/workflows/nightly.yml";
const RUST_ACTION: &str = ".github/actions/rust/action.yml";
const REFERENCE_DATA: &str = "crates/test-support/src/reference_data.rs";
const NEXTEST: &str = ".config/nextest.toml";
/// What a test that compares wall-clock time with a budget has in its name, so that nextest runs
/// it alone.
const TIMED: [&str; 4] = [
    "_ahead_of_the_channel_rate",
    "_ahead_of_realtime",
    "_ahead_of_the_audio_rate",
    "bounded_cost",
];
const TIMED_FILTER: &str =
    "test(/_ahead_of_(the_channel_rate|realtime|the_audio_rate)|bounded_cost/)";
const RUNNERS: [&str; 2] = ["cargo test ", "cargo nextest run "];
const VALUE_FLAGS: [&str; 5] = [
    "--features",
    "--run-ignored",
    "--bench",
    "--target",
    "--profile",
];

/// The tests one command picks by name.
#[derive(Debug, Default, PartialEq)]
struct Selection {
    packages: Vec<String>,
    lib: bool,
    target: Option<String>,
    exact: bool,
    filters: Vec<String>,
}

impl Selection {
    fn of(line: &str) -> Option<Self> {
        let (_, args) = RUNNERS.iter().find_map(|runner| line.split_once(runner))?;
        let mut args = args
            .split('`')
            .next()?
            .split_whitespace()
            .map(|arg| arg.trim_matches(['"', '\'']).to_owned());
        let mut found = Self::default();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "-p" => found.packages.extend(args.next()),
                "--test" => found.target = args.next(),
                "--skip" => found.filters.extend(args.next()),
                "--lib" => found.lib = true,
                "--exact" => found.exact = true,
                flag if VALUE_FLAGS.contains(&flag) => drop(args.next()),
                flag if flag.starts_with('-') => {}
                placeholder if placeholder.contains('<') => {}
                filter => found.filters.push(filter.to_owned()),
            }
        }
        Some(found)
    }

    fn stale(&self, root: &Path) -> Vec<String> {
        if self.packages.is_empty() || self.filters.is_empty() {
            return Vec::new();
        }
        let tests: Vec<String> = self
            .packages
            .iter()
            .flat_map(|package| self.tests(&package_dir(root, package)))
            .collect();
        let named = |filter: &str| {
            tests.iter().any(|test| {
                if self.exact {
                    test == filter
                } else {
                    test.contains(filter)
                }
            })
        };
        self.filters
            .iter()
            .filter(|filter| !named(filter))
            .map(|filter| format!("{filter} in {}", self.packages.join(", ")))
            .collect()
    }

    fn tests(&self, package: &Path) -> Vec<String> {
        let mut found = Vec::new();
        if self.lib || self.target.is_none() {
            found.extend(tests_under(&package.join("src"), None));
        }
        if !self.lib {
            for target in targets(&package.join("tests")) {
                if self.target.as_ref().is_none_or(|wanted| *wanted == target) {
                    found.extend(tests_under(&package.join("tests"), Some(&target)));
                }
            }
        }
        found
    }
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

fn package_dir(root: &Path, package: &str) -> PathBuf {
    let name = format!("name = \"{package}\"");
    ["crates", "apps"]
        .iter()
        .flat_map(|tree| std::fs::read_dir(root.join(tree)).expect("a source tree"))
        .map(|entry| entry.expect("a directory entry").path())
        .find(|dir| {
            let manifest = dir.join("Cargo.toml");
            manifest.is_file() && read(&manifest).lines().any(|line| line == name)
        })
        .unwrap_or_else(|| panic!("no package {package}"))
}

fn targets(tests: &Path) -> Vec<String> {
    let mut found: Vec<String> = sources::files(tests, &["rs"])
        .expect("test sources")
        .iter()
        .filter_map(|file| {
            module_path(file.strip_prefix(tests).ok()?)
                .into_iter()
                .next()
        })
        .collect();
    found.dedup();
    found
}

/// The modules a source file's place in its tree stands for.
fn module_path(file: &Path) -> Vec<String> {
    let mut path: Vec<String> = file
        .with_extension("")
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect();
    if path
        .last()
        .is_some_and(|last| ["lib", "main", "mod"].contains(&last.as_str()))
    {
        path.pop();
    }
    path
}

/// The full names of the tests under `tree`, of one integration `target` when it is given. Tests
/// in a file syn cannot parse are left out, so naming one counts as stale.
fn tests_under(tree: &Path, target: Option<&str>) -> Vec<String> {
    let mut found = Vec::new();
    for file in sources::files(tree, &["rs"]).expect("sources") {
        let mut path = module_path(file.strip_prefix(tree).expect("a file under its tree"));
        if let Some(target) = target {
            if path.first().is_none_or(|first| first != target) {
                continue;
            }
            path.remove(0);
        }
        let Ok(parsed) = syn::parse_file(&read(&file)) else {
            continue;
        };
        collect(&parsed.items, &mut path, &mut found);
    }
    found
}

fn collect(items: &[Item], path: &mut Vec<String>, found: &mut Vec<String>) {
    for item in items {
        match item {
            Item::Fn(function) if function.attrs.iter().any(is_test) => {
                path.push(function.sig.ident.to_string());
                found.push(path.join("::"));
                path.pop();
            }
            Item::Mod(module) => {
                if let Some((_, items)) = &module.content {
                    path.push(module.ident.to_string());
                    collect(items, path, found);
                    path.pop();
                }
            }
            _ => {}
        }
    }
}

fn is_test(attribute: &syn::Attribute) -> bool {
    attribute
        .path()
        .segments
        .last()
        .is_some_and(|segment| segment.ident == "test")
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// Joins what `\` and a folded `run: >` spread over several lines.
fn commands(text: &str) -> Vec<String> {
    let mut joined: Vec<String> = Vec::new();
    let mut continued = false;
    let mut folded: Option<usize> = None;
    for line in text.lines() {
        if folded.is_some_and(|at| !line.trim().is_empty() && indent(line) <= at) {
            folded = None;
        }
        let body = line.trim().trim_end_matches('\\');
        match joined.last_mut() {
            Some(last) if continued || folded.is_some() => {
                last.push(' ');
                last.push_str(body);
            }
            _ => joined.push(body.to_owned()),
        }
        continued = line.ends_with('\\');
        if line.ends_with("run: >") {
            folded = Some(indent(line));
        }
    }
    joined
}

/// The jobs of a workflow, each with its own lines.
fn jobs(workflow: &str) -> Vec<(&str, Vec<&str>)> {
    let mut found: Vec<(&str, Vec<&str>)> = Vec::new();
    for line in workflow.lines().skip_while(|line| *line != "jobs:").skip(1) {
        match line.strip_suffix(':') {
            Some(name) if indent(line) == 2 => found.push((name.trim(), Vec::new())),
            _ => {
                if let Some((_, lines)) = found.last_mut() {
                    lines.push(line.trim());
                }
            }
        }
    }
    found
}

fn after<'a>(text: &'a str, open: &str) -> Option<&'a str> {
    let (_, rest) = text.rsplit_once(open)?;
    rest.split_once(')').map(|(name, _)| name)
}

/// The tests a nextest filter names in full, each in the binary named before it.
fn nextest_rules(config: &str) -> Vec<Selection> {
    let mut found = Vec::new();
    for line in config.lines().filter(|line| line.starts_with("filter = ")) {
        for (at, _) in line.match_indices("test(=") {
            let binary = after(&line[..at], "binary_id(").expect("a binary before the test");
            let (package, target) = match binary.split_once("::") {
                Some((package, target)) => (package, Some(target.to_owned())),
                None => (binary, None),
            };
            let (test, _) = line[at + "test(=".len()..]
                .split_once(')')
                .expect("a closed filter");
            found.push(Selection {
                packages: vec![package.to_owned()],
                lib: target.is_none(),
                target,
                exact: true,
                filters: vec![test.to_owned()],
            });
        }
    }
    found
}

#[test]
fn every_test_a_workflow_or_the_docs_name_exists() {
    let root = root();
    let mut files = sources::files(&root.join(WORKFLOWS), &["yml"]).expect("workflows");
    files.extend(sources::files(&root.join("docs/develop"), &["md"]).expect("docs"));
    let mut stale = Vec::new();
    for file in files {
        for selection in commands(&read(&file))
            .iter()
            .filter_map(|line| Selection::of(line))
        {
            for filter in selection.stale(&root) {
                stale.push(format!("{}: {filter}", file.display()));
            }
        }
    }
    assert!(stale.is_empty(), "no such test:\n{}", stale.join("\n"));
}

#[test]
fn every_test_the_nextest_config_names_exists() {
    let root = root();
    let rules = nextest_rules(&read(&root.join(NEXTEST)));
    assert!(!rules.is_empty());
    for rule in rules {
        assert_eq!(rule.stale(&root), Vec::<String>::new());
    }
}

/// One function of a source file as text: its attributes, its name and what follows up to the
/// next function.
struct Function<'a> {
    attributes: Vec<&'a str>,
    name: &'a str,
    body: String,
}

impl Function<'_> {
    fn has(&self, attribute: &str) -> bool {
        self.attributes
            .iter()
            .any(|line| line.starts_with(attribute))
    }

    fn calls(&self, name: &str) -> bool {
        self.body.match_indices(name).any(|(at, _)| {
            let before = self.body[..at].chars().next_back();
            self.body[at + name.len()..].starts_with('(')
                && !before.is_some_and(|c| c.is_alphanumeric() || c == '_')
        })
    }
}

fn functions(source: &str) -> Vec<Function<'_>> {
    let mut found: Vec<Function<'_>> = Vec::new();
    let mut attributes = Vec::new();
    for line in source.lines().map(str::trim) {
        if line.starts_with("#[") {
            attributes.push(line);
            continue;
        }
        let signature = line.trim_start_matches("pub ").strip_prefix("fn ");
        if let Some((name, _)) = signature.and_then(|rest| rest.split_once(['(', '<'])) {
            found.push(Function {
                attributes: std::mem::take(&mut attributes),
                name,
                body: String::new(),
            });
            continue;
        }
        if line.starts_with("///") {
            continue;
        }
        attributes.clear();
        if let Some(function) = found.last_mut() {
            function.body.push_str(line);
            function.body.push('\n');
        }
    }
    found
}

/// The tests of one file that read reference data, themselves or through a helper beside them,
/// and are not ignored.
fn ungated(source: &str) -> Vec<String> {
    let functions = functions(source);
    let mut readers: Vec<&str> = functions
        .iter()
        .filter(|function| function.body.contains("reference_data::"))
        .map(|function| function.name)
        .collect();
    loop {
        let more: Vec<&str> = functions
            .iter()
            .filter(|function| !readers.contains(&function.name))
            .filter(|function| readers.iter().any(|reader| function.calls(reader)))
            .map(|function| function.name)
            .collect();
        if more.is_empty() {
            break;
        }
        readers.extend(more);
    }
    functions
        .iter()
        .filter(|function| readers.contains(&function.name))
        .filter(|function| function.has("#[test]") && !function.has("#[ignore"))
        .map(|function| function.name.to_owned())
        .collect()
}

#[test]
fn a_test_that_needs_reference_data_is_ignored() {
    let helper = "fn read() {\n    reference_data::x();\n}\n#[test]\nfn a() {\n    read();\n}\n";
    assert_eq!(ungated(helper), ["a"]);
    let root = root();
    let mut found = Vec::new();
    for file in sources::files(&root.join("crates"), &["rs"]).expect("sources") {
        let source = read(&file);
        if source.contains("reference_data::") {
            for test in ungated(&source) {
                found.push(format!("{}: {test}", file.display()));
            }
        }
    }
    assert!(
        found.is_empty(),
        "passes without its data:\n{}",
        found.join("\n")
    );
}

#[test]
fn nightly_fetches_or_names_every_reference_data_set() {
    let root = root();
    let source = read(&root.join(REFERENCE_DATA));
    let nightly = read(&root.join(NIGHTLY));
    let variables: Vec<&str> = source
        .split('"')
        .filter(|text| text.contains('_'))
        .filter(|text| {
            text.chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        })
        .collect();
    assert!(variables.contains(&"KNOWN_KEY_SAMPLES"));
    for variable in variables {
        assert!(nightly.contains(variable), "nightly leaves out {variable}");
    }
}

#[test]
fn a_test_against_the_clock_runs_alone() {
    let root = root();
    assert!(read(&root.join(NEXTEST)).contains(TIMED_FILTER));
    let mut shared = Vec::new();
    for file in sources::files(&root.join("crates"), &["rs"]).expect("sources") {
        for function in functions(&read(&file)) {
            if function.has("#[test]")
                && function.calls("realtime_budget")
                && !TIMED.iter().any(|name| function.name.contains(name))
            {
                shared.push(format!("{}: {}", file.display(), function.name));
            }
        }
    }
    assert!(
        shared.is_empty(),
        "timed beside others:\n{}",
        shared.join("\n")
    );
}

#[test]
fn a_failed_run_saves_no_partial_cache() {
    assert!(read(&root().join(RUST_ACTION)).contains("cache-on-failure: false"));
}

#[test]
fn fuzz_corpora_outlive_the_actions_cache() {
    let nightly = read(&root().join(NIGHTLY));
    let jobs = jobs(&nightly);
    let (_, fuzz) = jobs
        .iter()
        .find(|(name, _)| *name == "fuzz")
        .expect("a fuzz job");
    assert!(!fuzz.iter().any(|line| line.contains("actions/cache")));
    let corpus = "name: fuzz-corpus-${{ matrix.target }}";
    assert!(fuzz.contains(&corpus));
    assert!(fuzz.contains(&"retention-days: 90"));
}

#[test]
fn a_shard_waits_only_for_its_own_architecture() {
    let ci = read(&root().join(CI));
    let jobs = jobs(&ci);
    for (test, build, label) in [
        ("test", "test-build", "label: [ubuntu]"),
        ("test-arm64", "test-build-arm64", "label: [ubuntu-arm64]"),
    ] {
        let lines = |wanted: &str| {
            let (_, lines) = jobs
                .iter()
                .find(|(name, _)| *name == wanted)
                .unwrap_or_else(|| panic!("no {wanted} job"));
            lines
        };
        assert!(lines(test).contains(&format!("needs: {build}").as_str()));
        assert!(lines(test).contains(&label) && lines(build).contains(&label));
    }
}

#[test]
fn a_folded_command_is_read_whole() {
    let text =
        "      - run: >\n          cargo test -p a --lib\n          b::c -- --exact\n      - x";
    let selections: Vec<Selection> = commands(text)
        .iter()
        .filter_map(|line| Selection::of(line))
        .collect();
    assert_eq!(
        selections,
        [Selection {
            packages: vec!["a".to_owned()],
            lib: true,
            target: None,
            exact: true,
            filters: vec!["b::c".to_owned()],
        }]
    );
}

#[test]
fn a_commit_counts_as_tested_only_after_every_nightly_test_job() {
    let nightly = read(&root().join(NIGHTLY));
    let jobs = jobs(&nightly);
    let lines = |wanted: &str| {
        let (_, lines) = jobs
            .iter()
            .find(|(name, _)| *name == wanted)
            .unwrap_or_else(|| panic!("no {wanted} job"));
        lines
    };
    assert!(
        lines("changed")
            .iter()
            .any(|line| line.contains("commits/nightly-tested\""))
    );
    let needed: Vec<&str> = lines("tested")
        .iter()
        .skip_while(|line| **line != "needs:")
        .skip(1)
        .map_while(|line| line.strip_prefix("- "))
        .collect();
    let gated: Vec<&str> = jobs
        .iter()
        .filter(|(_, lines)| lines.contains(&"needs: changed"))
        .map(|(name, _)| *name)
        .collect();
    assert!(!gated.is_empty());
    assert_eq!(needed, gated);
}

#[test]
fn compose_hands_every_server_variable_to_the_container() {
    let root = root();
    let compose = read(&root.join("docker-compose.yml"));
    let mut variables = 0;
    for file in sources::files(&root.join("apps/sdrmm/src"), &["rs"]).expect("server sources") {
        for rest in read(&file).split("env = \"").skip(1) {
            let (name, _) = rest.split_once('"').expect("a closed name");
            variables += 1;
            assert!(
                compose
                    .lines()
                    .any(|line| line.trim_start().starts_with(&format!("{name}:"))),
                "docker-compose.yml leaves out {name}"
            );
        }
    }
    assert!(variables > 0);
}
