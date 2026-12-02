use std::{
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};

use crate::target_dir;

mod distribution;
mod e2e;
mod privacy;
mod scan;

pub(crate) const XCODEGEN_VERSION: &str = "2.46.0";
pub(crate) const XCODEGEN_URL: &str =
    "https://github.com/yonaskolb/XcodeGen/releases/download/2.46.0/xcodegen.zip";
pub(crate) const XCODEGEN_SHA256: &str =
    "4d9e34b62172d645eed6457cac13fc222569974098ef4ee9c3368bedf0196806";
const APP_DIR: &str = "apps/ios";
const PROJECT: &str = "apps/ios/SDRmm.xcodeproj";
const SCHEME: &str = "SDRmm";
const XCFRAMEWORK_PLIST: &str = "Core/Artifacts/SdrmmMobileFFI.xcframework/Info.plist";
const DEVICE_LIBRARY: &str =
    "Core/Artifacts/SdrmmMobileFFI.xcframework/ios-arm64/libsdrmm_mobile_core.a";
const SWIFT_BINDINGS: &str = "Core/Generated/SdrmmCore.swift";
const PRIVACY_MANIFEST: &str = "Support/PrivacyInfo.xcprivacy";
const VERSION_XCCONFIG: &str = "Config/Version.xcconfig";
const SIMULATOR_ENV: &str = "SDRMM_IOS_SIMULATOR";
const NEEDS_MAC: &str = "iOS builds need macOS with Xcode 27";
const UNIT_TESTS: &str = "SDRmmTests";
const UI_TESTS: &str = "SDRmmUITests";
/// The simulator now and then kills or fails to stop the app between UI tests; a real failure
/// fails every attempt.
const UI_ATTEMPTS: &str = "2";

#[derive(Clone, Debug, clap::Subcommand)]
pub(crate) enum IosAction {
    /// Builds the core library and generates the Xcode project
    Generate,
    /// Builds the app for the simulator
    Build,
    /// Runs the unit tests on the simulator
    Test {
        /// Also runs the UI tests
        #[arg(long)]
        ui: bool,
        /// Runs only these tests
        #[arg(long)]
        only: Vec<String>,
    },
    /// Lints the Swift sources
    Lint,
    /// Runs the end-to-end tests against a local server
    E2e,
    /// Archives a release build
    Archive,
    /// Uploads the archive to App Store Connect
    Upload,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Simulator {
    name: String,
    device_type: &'static str,
    runtime: &'static str,
}

impl Simulator {
    fn named(custom: Option<&str>) -> Self {
        Self {
            name: custom.unwrap_or("iPhone 17").to_owned(),
            device_type: "com.apple.CoreSimulator.SimDeviceType.iPhone-17",
            runtime: "com.apple.CoreSimulator.SimRuntime.iOS-27-0",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TestRun {
    label: &'static str,
    selection: Vec<String>,
    retry: bool,
}

pub(crate) fn run(root: &Path, action: &IosAction) -> Result<()> {
    match action {
        IosAction::Lint => lint(root),
        IosAction::E2e => on_mac(|| e2e(root)),
        IosAction::Generate => on_mac(|| generate(root)),
        IosAction::Build => on_mac(|| build(root)),
        IosAction::Test { ui, only } => on_mac(|| test(root, &test_runs(*ui, only))),
        IosAction::Archive => on_mac(|| archive(root)),
        IosAction::Upload => on_mac(|| distribution::upload(root)),
    }
}

pub(crate) fn check(root: &Path) -> Result<()> {
    report(&scan::scan_tree(root)?)?;
    println!("ios scanner: no comments, em dashes or long files");
    Ok(())
}

fn report(findings: &[scan::Finding]) -> Result<()> {
    if findings.is_empty() {
        return Ok(());
    }
    for found in findings {
        eprintln!("{found}");
    }
    bail!("{} Swift rule findings in apps/ios", findings.len())
}

fn on_mac(work: impl FnOnce() -> Result<()>) -> Result<()> {
    if !cfg!(target_os = "macos") {
        bail!(NEEDS_MAC);
    }
    work()
}

fn lint(root: &Path) -> Result<()> {
    check(root)?;
    on_mac(|| {
        let app = root.join(APP_DIR);
        crate::run(
            "xcrun",
            &[
                "swift-format",
                "lint",
                "--strict",
                "--recursive",
                "--configuration",
                &display(&app.join(".swift-format")),
                &display(&app.join("App")),
                &display(&app.join("AppTests")),
                &display(&app.join("AppUITests")),
            ],
            root,
        )
    })
}

fn derived_data(root: &Path) -> PathBuf {
    target_dir(root).join("ios/DerivedData")
}

fn display(path: &Path) -> String {
    path.display().to_string()
}

fn generate(root: &Path) -> Result<()> {
    core_artifacts(root)?;
    write_version(root)?;
    let xcodegen = xcodegen(root)?;
    crate::run(
        &display(&xcodegen),
        &["generate", "--spec", "project.yml", "--project", "."],
        &root.join(APP_DIR),
    )
}

fn core_artifacts(root: &Path) -> Result<()> {
    let app = root.join(APP_DIR);
    crate::mobile::ios_artifacts(root, &app.join("Core"))?;
    for produced in [XCFRAMEWORK_PLIST, SWIFT_BINDINGS] {
        ensure!(
            app.join(produced).is_file(),
            "{produced} missing after the core build"
        );
    }
    Ok(())
}

fn write_version(root: &Path) -> Result<()> {
    let manifest = std::fs::read_to_string(root.join("Cargo.toml")).context("read Cargo.toml")?;
    let version = workspace_version(&manifest)
        .context("Cargo.toml names no version under [workspace.package]")?;
    let path = root.join(APP_DIR).join(VERSION_XCCONFIG);
    let build = std::env::var("SDRMM_IOS_BUILD_NUMBER").ok();
    let content = distribution::version_config(version, build.as_deref())?;
    if std::fs::read_to_string(&path).is_ok_and(|current| current == content) {
        return Ok(());
    }
    std::fs::write(&path, content).with_context(|| format!("write {}", path.display()))
}

fn workspace_version(manifest: &str) -> Option<&str> {
    let mut section = "";
    for line in manifest.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            section = trimmed;
            continue;
        }
        if section != "[workspace.package]" {
            continue;
        }
        let Some(value) = trimmed.strip_prefix("version") else {
            continue;
        };
        let value = value.trim_start().strip_prefix('=')?.trim();
        return value.strip_prefix('"')?.strip_suffix('"');
    }
    None
}

fn xcodegen(root: &Path) -> Result<PathBuf> {
    let cache = target_dir(root)
        .join("tools")
        .join(format!("xcodegen-{XCODEGEN_VERSION}"));
    let binary = cache.join("xcodegen/bin/xcodegen");
    if reports_version(&binary) {
        return Ok(binary);
    }
    std::fs::create_dir_all(&cache).with_context(|| format!("create {}", cache.display()))?;
    let zip = cache.join("xcodegen.zip");
    crate::run("curl", &["-fsSL", "-o", &display(&zip), XCODEGEN_URL], root)?;
    let bytes = std::fs::read(&zip).with_context(|| format!("read {}", zip.display()))?;
    if let Err(error) = verify_sha256(&bytes, XCODEGEN_SHA256) {
        std::fs::remove_file(&zip).with_context(|| format!("remove {}", zip.display()))?;
        return Err(error);
    }
    crate::run(
        "ditto",
        &["-x", "-k", &display(&zip), &display(&cache)],
        root,
    )?;
    ensure!(
        reports_version(&binary),
        "{} does not report version {XCODEGEN_VERSION}",
        binary.display()
    );
    Ok(binary)
}

fn reports_version(binary: &Path) -> bool {
    Command::new(binary)
        .arg("--version")
        .output()
        .is_ok_and(|output| {
            output.status.success()
                && String::from_utf8_lossy(&output.stdout).contains(XCODEGEN_VERSION)
        })
}

fn verify_sha256(bytes: &[u8], expected: &str) -> Result<()> {
    let actual: String = Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    ensure!(
        actual == expected.to_ascii_lowercase(),
        "xcodegen.zip sha256 is {actual}, expected {expected}"
    );
    Ok(())
}

fn xcodebuild(root: &Path, args: &[&str], env: &[(&str, &str)]) -> Result<()> {
    let project = display(&root.join(PROJECT));
    let derived = display(&derived_data(root));
    let mut all = vec![
        "-project",
        &project,
        "-scheme",
        SCHEME,
        "-derivedDataPath",
        &derived,
        "-quiet",
    ];
    all.extend_from_slice(args);
    let authentication = distribution::authentication()?;
    all.extend(authentication.iter().map(String::as_str));
    crate::run_with_env("xcodebuild", &all, root, env)
}

fn build(root: &Path) -> Result<()> {
    generate(root)?;
    xcodebuild(
        root,
        &[
            "-configuration",
            "Debug",
            "-destination",
            "generic/platform=iOS Simulator",
            "build-for-testing",
        ],
        &[],
    )
}

fn test_runs(ui: bool, only: &[String]) -> Vec<TestRun> {
    let run = |label, selection: &[String], retry| TestRun {
        label,
        selection: selection.to_vec(),
        retry,
    };
    if !only.is_empty() {
        return vec![run("only", only, false)];
    }
    let mut runs = vec![run("unit", &[UNIT_TESTS.to_owned()], false)];
    if ui {
        runs.push(run("ui", &[UI_TESTS.to_owned()], true));
    }
    runs
}

fn test(root: &Path, runs: &[TestRun]) -> Result<()> {
    build(root)?;
    let udid = ensure_simulator(&Simulator::named(
        std::env::var(SIMULATOR_ENV).ok().as_deref(),
    ))?;
    for run in runs {
        let bundle = result_bundle(root, run.label)?;
        let counts = match run_tests(root, &udid, run, &bundle, &[]) {
            Err(error) if run.retry => rerun_failed(root, &udid, &bundle, error)?,
            outcome => outcome?,
        };
        counts.require_tests(&run.selection)?;
    }
    Ok(())
}

/// xcodebuild retries a failed test but not one whose runner crashed, as when the simulator's
/// testmanagerd hangs and is killed; a rebooted simulator gives those one more go.
fn rerun_failed(root: &Path, udid: &str, bundle: &str, error: anyhow::Error) -> Result<Counts> {
    let tree = match xcresult(bundle, "tests") {
        Ok(tree) => tree,
        Err(read) => return Err(error.context(read)),
    };
    let failed = failed_tests(&tree)?;
    if failed.is_empty() {
        return Err(error);
    }
    println!(
        "{error:#}\nrerunning {} on a rebooted simulator",
        failed.join(", ")
    );
    crate::run("xcrun", &["simctl", "shutdown", udid], root)?;
    boot(root, udid)?;
    let rerun = TestRun {
        label: "ui-rerun",
        selection: failed,
        retry: true,
    };
    run_tests(root, udid, &rerun, &result_bundle(root, rerun.label)?, &[])
}

fn failed_tests(tree: &serde_json::Value) -> Result<Vec<String>> {
    let mut failed = Vec::new();
    collect_failed(&tree["testNodes"], &mut failed)?;
    Ok(failed)
}

fn collect_failed(nodes: &serde_json::Value, failed: &mut Vec<String>) -> Result<()> {
    for node in nodes.as_array().into_iter().flatten() {
        if node["nodeType"] == "Test Case" {
            if node["result"] == "Failed" {
                failed.push(test_id(node)?);
            }
        } else {
            collect_failed(&node["children"], failed)?;
        }
    }
    Ok(())
}

/// `test://com.apple.xcode/<project>/<bundle>/<class>/<method>` to the
/// `<bundle>/<class>/<method>` that `-only-testing` takes.
fn test_id(node: &serde_json::Value) -> Result<String> {
    let url = node["nodeIdentifierURL"].as_str().unwrap_or_default();
    url.strip_prefix("test://com.apple.xcode/")
        .and_then(|path| path.split_once('/'))
        .map(|(_, id)| id.to_owned())
        .with_context(|| format!("failed test without a test id: {node}"))
}

fn e2e(root: &Path) -> Result<()> {
    build(root)?;
    let custom = std::env::var(SIMULATOR_ENV).ok();
    let udid = ensure_simulator(&Simulator::named(custom.as_deref()))?;
    let server = e2e::Server::start(root, &target_dir(root))?;
    boot(root, &udid)?;
    let env = server.open_for_phones(root)?;
    let env: Vec<(&str, &str)> = env
        .iter()
        .map(|(key, value)| (*key, value.as_str()))
        .collect();
    let run = TestRun {
        label: "e2e",
        selection: vec![e2e::SELECTION.to_owned()],
        retry: false,
    };
    let counts = run_tests(root, &udid, &run, &result_bundle(root, run.label)?, &env)?;
    drop(server);
    counts.require_passed(&run.selection)
}

fn result_bundle(root: &Path, label: &str) -> Result<String> {
    let results = target_dir(root).join("ios/results");
    std::fs::create_dir_all(&results).with_context(|| format!("create {}", results.display()))?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("clock before 1970")?
        .as_secs();
    Ok(display(&results.join(format!("{label}-{stamp}.xcresult"))))
}

fn run_tests(
    root: &Path,
    udid: &str,
    run: &TestRun,
    bundle: &str,
    env: &[(&str, &str)],
) -> Result<Counts> {
    let destination = format!("platform=iOS Simulator,id={udid}");
    let only: Vec<String> = run
        .selection
        .iter()
        .map(|selected| format!("-only-testing:{selected}"))
        .collect();
    let mut args = vec![
        "-destination",
        &destination,
        "-resultBundlePath",
        bundle,
        "-parallel-testing-enabled",
        "NO",
        "-collect-test-diagnostics",
        "never",
    ];
    if run.retry {
        args.extend(["-retry-tests-on-failure", "-test-iterations", UI_ATTEMPTS]);
    }
    args.extend(only.iter().map(String::as_str));
    args.push("test-without-building");
    let ran = xcodebuild(root, &args, env);
    let counts = xcresult(bundle, "summary").and_then(|summary| Counts::from_summary(&summary));
    if let Ok(counts) = &counts {
        println!("{}: {counts}", run.label);
    }
    ran?;
    counts
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Counts {
    passed: u64,
    failed: u64,
    skipped: u64,
}

impl Counts {
    fn from_summary(summary: &serde_json::Value) -> Result<Self> {
        let count = |key: &str| {
            summary[key]
                .as_u64()
                .with_context(|| format!("xcresulttool summary has no `{key}`"))
        };
        Ok(Self {
            passed: count("passedTests")?,
            failed: count("failedTests")?,
            skipped: count("skippedTests")?,
        })
    }

    fn require_tests(self, selection: &[String]) -> Result<()> {
        ensure!(
            self.passed + self.failed + self.skipped > 0,
            "no tests ran for {}",
            selection.join(", ")
        );
        Ok(())
    }

    fn require_passed(self, selection: &[String]) -> Result<()> {
        ensure!(
            self.passed > 0 && self.failed == 0 && self.skipped == 0,
            "{} did not pass: {self}",
            selection.join(", ")
        );
        Ok(())
    }
}

impl std::fmt::Display for Counts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} passed, {} failed, {} skipped",
            self.passed, self.failed, self.skipped
        )
    }
}

fn xcresult(bundle: &str, report: &str) -> Result<serde_json::Value> {
    let output = Command::new("xcrun")
        .args([
            "xcresulttool",
            "get",
            "test-results",
            report,
            "--path",
            bundle,
        ])
        .output()
        .context("failed to spawn `xcrun xcresulttool`")?;
    ensure!(
        output.status.success(),
        "`xcresulttool` could not read {bundle}"
    );
    serde_json::from_slice(&output.stdout).context("parse `xcresulttool` output")
}

fn ensure_simulator(simulator: &Simulator) -> Result<String> {
    let output = Command::new("xcrun")
        .args(["simctl", "list", "devices", "available", "-j"])
        .output()
        .context("failed to spawn `xcrun simctl list`")?;
    ensure!(output.status.success(), "`xcrun simctl list` failed");
    let listing: serde_json::Value =
        serde_json::from_slice(&output.stdout).context("parse `simctl list` output")?;
    if let Some(udid) = find_device(&listing, simulator) {
        return Ok(udid);
    }
    println!(
        "$ xcrun simctl create \"{}\" {} {}",
        simulator.name, simulator.device_type, simulator.runtime
    );
    let created = Command::new("xcrun")
        .args([
            "simctl",
            "create",
            &simulator.name,
            simulator.device_type,
            simulator.runtime,
        ])
        .output()
        .context("failed to spawn `xcrun simctl create`")?;
    ensure!(
        created.status.success(),
        "`xcrun simctl create` failed: {}",
        String::from_utf8_lossy(&created.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&created.stdout).trim().to_owned())
}

fn boot(root: &Path, udid: &str) -> Result<()> {
    crate::run("xcrun", &["simctl", "bootstatus", udid, "-b"], root)
}

fn find_device(listing: &serde_json::Value, simulator: &Simulator) -> Option<String> {
    listing["devices"][simulator.runtime]
        .as_array()?
        .iter()
        .find(|device| device["name"].as_str() == Some(simulator.name.as_str()))
        .and_then(|device| device["udid"].as_str())
        .map(str::to_owned)
}

fn archive(root: &Path) -> Result<()> {
    generate(root)?;
    let app = root.join(APP_DIR);
    let output = Command::new(rust_nm()?)
        .arg("-u")
        .arg(app.join(DEVICE_LIBRARY))
        .output()
        .context("failed to spawn Rust llvm-nm")?;
    ensure!(
        output.status.success(),
        "Rust llvm-nm failed on the core library: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let required = privacy::required_categories(&String::from_utf8_lossy(&output.stdout));
    let manifest = std::fs::read_to_string(app.join(PRIVACY_MANIFEST))
        .with_context(|| format!("read {PRIVACY_MANIFEST}"))?;
    privacy::check_manifest(&required, &manifest)?;
    let archive = display(&target_dir(root).join("ios/SDRmm.xcarchive"));
    xcodebuild(
        root,
        &[
            "-configuration",
            "Release",
            "-destination",
            "generic/platform=iOS",
            "-archivePath",
            &archive,
            "-allowProvisioningUpdates",
            "archive",
        ],
        &[],
    )
}

fn rust_nm() -> Result<PathBuf> {
    let output = Command::new("rustc")
        .args(["--print", "target-libdir"])
        .output()
        .context("locate Rust LLVM tools")?;
    ensure!(
        output.status.success(),
        "rustc could not locate its libraries"
    );
    let directory = String::from_utf8(output.stdout).context("Rust library path is not UTF-8")?;
    let binary = Path::new(directory.trim())
        .parent()
        .context("Rust library path has no parent")?
        .join("bin/llvm-nm");
    ensure!(
        binary.is_file(),
        "Rust llvm-nm missing; run `rustup component add llvm-tools-preview`"
    );
    Ok(binary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_mismatch_is_an_error() {
        let error = verify_sha256(b"xcodegen", XCODEGEN_SHA256).expect_err("wrong digest");
        assert!(error.to_string().contains(XCODEGEN_SHA256), "{error}");
    }

    #[test]
    fn sha256_match_passes() {
        verify_sha256(
            b"abc",
            "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD",
        )
        .expect("digest of abc");
    }

    #[test]
    fn workspace_version_is_read_from_its_section() {
        let manifest = "[package]\nversion = \"9.9.9\"\n[workspace.package]\nedition = \"2024\"\nversion = \"1.2.3\"\n";
        assert_eq!(workspace_version(manifest), Some("1.2.3"));
        assert_eq!(workspace_version("[workspace]\nversion = \"1\"\n"), None);
    }

    #[test]
    fn default_runs_are_unit_then_ui() {
        let runs: Vec<_> = test_runs(true, &[])
            .into_iter()
            .map(|run| (run.label, run.selection, run.retry))
            .collect();
        assert_eq!(
            runs,
            vec![
                ("unit", vec![UNIT_TESTS.to_owned()], false),
                ("ui", vec![UI_TESTS.to_owned()], true),
            ]
        );
        assert_eq!(test_runs(false, &[]).len(), 1);
    }

    #[test]
    fn only_replaces_the_default_selection() {
        let only = vec![
            "SDRmmTests/KeychainVaultTests".to_owned(),
            "SDRmmTests/AppLaunchTests".to_owned(),
        ];
        let runs = test_runs(true, &only);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].selection, only);
    }

    #[test]
    fn a_custom_simulator_name_keeps_device_type_and_runtime() {
        assert_eq!(
            Simulator::named(Some("SDRmm-X")),
            Simulator {
                name: "SDRmm-X".to_owned(),
                ..Simulator::named(None)
            }
        );
    }

    #[test]
    fn find_device_matches_name_within_runtime() {
        let simulator = Simulator::named(None);
        let listing = serde_json::json!({
            "devices": {
                "com.apple.CoreSimulator.SimRuntime.iOS-26-0": [{"name": "iPhone 17", "udid": "OLD"}],
                "com.apple.CoreSimulator.SimRuntime.iOS-27-0": [
                    {"name": "iPhone 17 Pro", "udid": "PRO"},
                    {"name": "iPhone 17", "udid": "NEW"}
                ]
            }
        });
        assert_eq!(find_device(&listing, &simulator), Some("NEW".to_owned()));
        assert_eq!(find_device(&serde_json::json!({}), &simulator), None);
    }

    #[test]
    fn result_summary_counts_tests() {
        let summary = serde_json::json!({"passedTests": 62, "failedTests": 1, "skippedTests": 2});
        let counts = Counts::from_summary(&summary).expect("counts");
        assert_eq!(counts.to_string(), "62 passed, 1 failed, 2 skipped");
        let error =
            Counts::from_summary(&serde_json::json!({"passedTests": 1})).expect_err("missing keys");
        assert!(error.to_string().contains("failedTests"), "{error}");
    }

    #[test]
    fn failed_tests_are_named_for_only_testing() {
        let case = |name: &str, result: &str| {
            serde_json::json!({
                "nodeType": "Test Case",
                "nodeIdentifierURL": format!("test://com.apple.xcode/SDRmm/SDRmmUITests/{name}"),
                "result": result,
                "children": [{"nodeType": "Failure Message", "result": "Failed"}]
            })
        };
        let suite = serde_json::json!({
            "nodeType": "Test Suite",
            "result": "Failed",
            "children": [
                case("DfDriveUITests/testClearAsksConfirmation", "Failed"),
                case("DfDriveUITests/testRoseAndGuidance", "Passed"),
                case("EndToEndUITests/testPairAndHuntAgainstServer", "Skipped"),
            ]
        });
        let tree =
            serde_json::json!({"testNodes": [{"nodeType": "Test Plan", "children": [suite]}]});
        assert_eq!(
            failed_tests(&tree).expect("ids"),
            vec!["SDRmmUITests/DfDriveUITests/testClearAsksConfirmation".to_owned()]
        );
        let nameless =
            serde_json::json!({"testNodes": [{"nodeType": "Test Case", "result": "Failed"}]});
        failed_tests(&nameless).expect_err("a failure must not be dropped");
    }

    #[test]
    fn a_selection_that_runs_nothing_fails() {
        let none = Counts {
            passed: 0,
            failed: 0,
            skipped: 0,
        };
        let error = none
            .require_tests(&["SDRmmTests/Typo".to_owned()])
            .expect_err("empty run");
        assert!(error.to_string().contains("SDRmmTests/Typo"), "{error}");
        Counts { skipped: 1, ..none }
            .require_tests(&[])
            .expect("a skipped test still ran");
    }

    #[test]
    fn e2e_needs_every_selected_test_to_pass() {
        let selection = [e2e::SELECTION.to_owned()];
        let passed = Counts {
            passed: 1,
            failed: 0,
            skipped: 0,
        };
        passed.require_passed(&selection).expect("passed");
        for counts in [
            Counts {
                skipped: 1,
                ..passed
            },
            Counts {
                failed: 1,
                ..passed
            },
            Counts {
                passed: 0,
                ..passed
            },
        ] {
            let error = counts.require_passed(&selection).expect_err("not passed");
            assert!(error.to_string().contains(e2e::SELECTION), "{error}");
        }
    }
}
