use std::path::{Path, PathBuf};

use syn::Item;

use super::{root, sources};

const WORKFLOWS: &str = ".github/workflows";
const NIGHTLY: &str = ".github/workflows/nightly.yml";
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
    let rules = nextest_rules(&read(&root.join(".config/nextest.toml")));
    assert!(!rules.is_empty());
    for rule in rules {
        assert_eq!(rule.stale(&root), Vec::<String>::new());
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
