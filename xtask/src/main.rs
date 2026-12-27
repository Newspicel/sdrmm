#[cfg(unix)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    collections::HashSet,
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, RecvTimeoutError},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use notify::{Config, Event, EventKind, PollWatcher, RecursiveMode, Watcher};
pub(crate) use xtask_release::dist::release_features;
pub(crate) use xtask_release::media::{ensure_target, media_dir, media_env};
pub(crate) use xtask_release::proc::{run, run_with_env, utf8};
pub(crate) use xtask_release::web::{PNPM, ensure_web_deps};

mod architecture;
mod bandplan;
mod comments;
mod generators;
mod ios;
mod licenses;
mod mobile;
#[cfg(test)]
mod site;
mod size;
mod sources;
mod units;
#[cfg(test)]
mod workflows;

#[derive(Parser)]
#[command(name = "xtask", about = "SDRmm workspace tasks")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Regenerates every file generated from the wire types
    Codegen,
    /// Regenerates the third-party notices
    Licenses,
    /// Runs the server and the Vite dev server
    Dev {
        /// Restarts the server when Rust sources change
        #[arg(long)]
        watch: bool,
    },
    /// Runs the static gates
    Check,
    /// Runs the workspace, web and site tests
    #[command(args_conflicts_with_subcommands = true)]
    Test {
        #[command(subcommand)]
        step: Option<TestStep>,
        /// Runs every Rust test even after one fails
        #[arg(long)]
        no_fail_fast: bool,
    },
    /// Runs the performance gates
    Perf,
    /// Runs the channel tests under `ASan` and `UBSan` on nightly
    Sanitize,
    /// Fuzzes the targets in fuzz/ on nightly
    Fuzz {
        /// One fuzz target; without it every target runs
        #[arg(long)]
        target: Option<String>,
        /// Fuzzing time per target
        #[arg(long, default_value_t = 60)]
        seconds: u64,
        /// Parallel fuzz workers
        #[arg(long, default_value_t = 1)]
        jobs: u8,
        /// Minimizes the corpus instead of fuzzing
        #[arg(long)]
        minimize: bool,
    },
    /// Checks dependencies against the advisory database
    Audit,
    /// `--prebuilt DIR` runs what `test archive` packed into DIR instead of building it.
    Smoke {
        #[arg(long)]
        prebuilt: Option<PathBuf>,
    },
    /// Captures the UI screenshots into assets/ and the docs
    Screenshots,
    /// Regenerates the band plans from the regulators' publications
    Bandplan {
        /// Never downloads; fails when a source is not cached yet
        #[arg(long)]
        offline: bool,
    },
    /// Lints the desktop app; `--bundles` packages it, `--run` starts it.
    Desktop {
        /// Target triple; the host by default
        #[arg(long)]
        target: Option<String>,
        /// Installer formats to build, such as `app,dmg`
        #[arg(long, conflicts_with = "run")]
        bundles: Option<String>,
        /// Starts the desktop app
        #[arg(long)]
        run: bool,
    },
    #[command(flatten)]
    Release(xtask_release::Cmd),
    /// Builds and checks the phone core library
    Mobile(mobile::Mobile),
    /// Builds, tests and ships the iOS app
    Ios {
        #[command(subcommand)]
        action: ios::IosAction,
    },
    /// Fixtures, captures, comparisons and the other tools that build the decoders run in
    /// `xtask-gen`, so this binary stays small enough to build in seconds.
    #[command(external_subcommand)]
    Gen(Vec<String>),
}

fn main() -> Result<()> {
    match cli().cmd {
        Cmd::Codegen => codegen(&root()),
        Cmd::Licenses => licenses::run(&root(), PNPM),
        Cmd::Dev { watch } => dev(&root(), watch),
        Cmd::Check => check(&root()),
        Cmd::Test { step, no_fail_fast } => test(&root(), step.as_ref(), no_fail_fast),
        Cmd::Perf => perf(&root()),
        Cmd::Sanitize => sanitize(&root()),
        Cmd::Fuzz {
            target,
            seconds,
            jobs,
            minimize,
        } => fuzz(&root(), target.as_deref(), seconds, jobs, minimize),
        Cmd::Audit => audit(&root()),
        Cmd::Smoke { prebuilt } => smoke(&root(), prebuilt.as_deref()),
        Cmd::Screenshots => screenshots(&root()),
        Cmd::Bandplan { offline } => bandplan::run(&root(), offline),
        Cmd::Desktop {
            target,
            bundles,
            run,
        } => desktop(&root(), target.as_deref(), bundles.as_deref(), run),
        Cmd::Release(cmd) => xtask_release::run(&root(), &cmd),
        Cmd::Mobile(args) => mobile::run(&root(), &args),
        Cmd::Ios { action } => ios::run(&root(), &action),
        Cmd::Gen(args) => generators::run(&root(), &args),
    }
}

/// The generator commands live in `xtask-gen`, out of clap's sight here, so the help names them.
fn command() -> clap::Command {
    let generators = xtask_release::GEN_COMMANDS.join(", ");
    Cli::command().after_help(format!("Generators: {generators}"))
}

fn cli() -> Cli {
    Cli::from_arg_matches(&command().get_matches()).unwrap_or_else(|error| error.exit())
}

#[expect(clippy::expect_used)]
fn root() -> PathBuf {
    xtask_release::root().expect("workspace root")
}

fn codegen(root: &Path) -> Result<()> {
    generators::run(root, &["codegen"])?;
    openapi_typescript(root)
}

const OPENAPI: &str = "openapi.json";
const SCHEMA: &str = "web/src/generated/schema.d.ts";

fn openapi_typescript(root: &Path) -> Result<()> {
    run(
        PNPM,
        &[
            "--dir",
            "codegen",
            "exec",
            "openapi-typescript",
            utf8(&root.join(OPENAPI))?,
            "-o",
            utf8(&root.join(SCHEMA))?,
            "--alphabetize",
        ],
        root,
    )
}

fn dev(root: &Path, watch: bool) -> Result<()> {
    ensure_web_deps(root)?;
    #[cfg(unix)]
    let _interrupt_handler = InterruptHandler::install()?;

    let mut vite = None;
    let result = if watch {
        watch_rust_server(root, &mut vite)
    } else {
        run_rust_server(root, &mut vite)
    };

    if let Some(mut vite) = vite {
        kill_process_tree(&mut vite);
    }
    result
}

fn spawn_vite(root: &Path) -> Result<Child> {
    let mut vite = Command::new(PNPM);
    vite.args(["--dir", "web", "dev"]).current_dir(root);
    vite.stdin(Stdio::null());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut vite, 0);
    vite.spawn()
        .context("spawn vite dev server (is pnpm installed?)")
}

fn listening(addr: SocketAddr) -> bool {
    TcpStream::connect_timeout(&addr, DEV_POLL_INTERVAL).is_ok()
}

fn supervise_vite(root: &Path, vite: &mut Option<Child>) -> Result<()> {
    match vite {
        Some(child) => match child.try_wait().context("poll Vite dev server")? {
            Some(status) => bail!("Vite dev server exited with {status}"),
            None => Ok(()),
        },
        None if listening(DEV_SERVER_ADDR) => {
            *vite = Some(spawn_vite(root)?);
            Ok(())
        }
        None => Ok(()),
    }
}

fn run_rust_server(root: &Path, vite: &mut Option<Child>) -> Result<()> {
    let mut server = spawn_rust_server(root)?;
    let result = (|| -> Result<()> {
        loop {
            if dev_interrupted() {
                return Ok(());
            }
            supervise_vite(root, vite)?;
            if let Some(status) = server.try_wait().context("poll Rust server")? {
                ensure!(status.success(), "Rust server exited with {status}");
                return Ok(());
            }
            std::thread::sleep(DEV_POLL_INTERVAL);
        }
    })();

    kill_process_tree(&mut server);
    result
}

const DEV_POLL_INTERVAL: Duration = Duration::from_millis(100);
const DEV_SERVER_ADDR: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 8080);
const DEV_FILE_SCAN_INTERVAL: Duration = Duration::from_millis(500);
const DEV_RESTART_DEBOUNCE: Duration = Duration::from_millis(250);

fn watch_rust_server(root: &Path, vite: &mut Option<Child>) -> Result<()> {
    let (changes_tx, changes_rx) = mpsc::channel();
    let mut watcher = PollWatcher::new(
        changes_tx,
        Config::default().with_poll_interval(DEV_FILE_SCAN_INTERVAL),
    )
    .context("start backend watcher")?;
    watcher
        .watch(root, RecursiveMode::NonRecursive)
        .context("watch workspace manifests")?;
    for path in [root.join("crates"), root.join("apps/sdrmm")] {
        watcher
            .watch(&path, RecursiveMode::Recursive)
            .with_context(|| format!("watch {}", path.display()))?;
    }

    let mut server = Some(spawn_rust_server(root)?);
    let result = (|| -> Result<()> {
        let mut last_change = None;
        loop {
            if dev_interrupted() {
                return Ok(());
            }
            supervise_vite(root, vite)?;
            if let Some(child) = server.as_mut()
                && let Some(status) = child.try_wait().context("poll Rust server")?
            {
                eprintln!("Rust server exited with {status}; waiting for a backend change");
                server = None;
            }

            match changes_rx.recv_timeout(DEV_POLL_INTERVAL) {
                Ok(Ok(event)) if is_backend_change(root, &event) => {
                    last_change = Some(Instant::now());
                }
                Ok(Ok(_)) => {}
                Ok(Err(error)) => return Err(error).context("watch backend inputs"),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => bail!("backend watcher stopped"),
            }

            if last_change.is_some_and(|changed| changed.elapsed() >= DEV_RESTART_DEBOUNCE) {
                if let Some(mut child) = server.take() {
                    kill_process_tree(&mut child);
                }
                println!("backend changed; restarting Rust server");
                server = Some(spawn_rust_server(root)?);
                last_change = None;
            }
        }
    })();

    if let Some(mut child) = server {
        kill_process_tree(&mut child);
    }
    result
}

fn is_backend_change(root: &Path, event: &Event) -> bool {
    if matches!(event.kind, EventKind::Access(_)) {
        return false;
    }
    let crates = root.join("crates");
    let server = root.join("apps/sdrmm");
    let manifest = root.join("Cargo.toml");
    let lockfile = root.join("Cargo.lock");
    event.paths.iter().any(|path| {
        path == &manifest
            || path == &lockfile
            || path.starts_with(&crates)
            || path.starts_with(&server)
    })
}

fn rust_server_command(root: &Path, media: Option<&Path>) -> Command {
    let mut server = Command::new("cargo");
    server
        .args(["run", "-p", "sdrmm", "--", "--dev-cors"])
        .current_dir(root);
    if let Some(dir) = media {
        server.envs(media_env(dir));
    }
    server
}

fn spawn_rust_server(root: &Path) -> Result<Child> {
    let mut server = rust_server_command(root, media_dir(root, None)?.as_deref());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut server, 0);
    server.spawn().context("spawn Rust server")
}

#[cfg(unix)]
struct InterruptHandler(libc::sigaction);

#[cfg(unix)]
static DEV_INTERRUPTED: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
impl InterruptHandler {
    fn install() -> Result<Self> {
        DEV_INTERRUPTED.store(false, Ordering::Relaxed);
        let mut action = unsafe { std::mem::zeroed::<libc::sigaction>() };
        action.sa_sigaction = preserve_dev_supervisor as *const () as libc::sighandler_t;
        action.sa_flags = libc::SA_RESTART;
        unsafe { libc::sigemptyset(&raw mut action.sa_mask) };

        let mut previous = unsafe { std::mem::zeroed::<libc::sigaction>() };
        if unsafe { libc::sigaction(libc::SIGINT, &raw const action, &raw mut previous) } != 0 {
            return Err(std::io::Error::last_os_error()).context("install Ctrl-C handler");
        }
        Ok(Self(previous))
    }
}

#[cfg(unix)]
impl Drop for InterruptHandler {
    fn drop(&mut self) {
        unsafe { libc::sigaction(libc::SIGINT, &raw const self.0, std::ptr::null_mut()) };
    }
}

#[cfg(unix)]
extern "C" fn preserve_dev_supervisor(_: libc::c_int) {
    DEV_INTERRUPTED.store(true, Ordering::Relaxed);
}

#[cfg(unix)]
fn dev_interrupted() -> bool {
    DEV_INTERRUPTED.load(Ordering::Relaxed)
}

#[cfg(not(unix))]
fn dev_interrupted() -> bool {
    false
}

#[cfg(unix)]
fn kill_process_tree(child: &mut Child) {
    let group = -(child.id() as i32);
    unsafe { libc::kill(group, libc::SIGTERM) };
    for _ in 0..50 {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(100)),
            Err(_) => break,
        }
    }
    unsafe { libc::kill(group, libc::SIGKILL) };
    let _ = child.wait();
}

#[cfg(not(unix))]
fn kill_process_tree(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(all(test, unix))]
mod dev_tests {
    use super::*;

    const HELPER_ENV: &str = "SDRMM_XTASK_INTERRUPT_HELPER";

    #[test]
    fn interrupt_handler_keeps_supervisor_alive() {
        let status = Command::new(std::env::current_exe().expect("locate test binary"))
            .args([
                "--ignored",
                "--exact",
                "dev_tests::interrupt_handler_helper",
            ])
            .env(HELPER_ENV, "1")
            .status()
            .expect("run interrupt helper");
        assert!(status.success(), "interrupt helper exited with {status}");
    }

    #[test]
    #[ignore = "runs only as the child of interrupt_handler_keeps_supervisor_alive"]
    fn interrupt_handler_helper() {
        if std::env::var_os(HELPER_ENV).is_none() {
            return;
        }
        let _handler = InterruptHandler::install().expect("install Ctrl-C handler");
        assert_eq!(unsafe { libc::raise(libc::SIGINT) }, 0);
        assert!(dev_interrupted());
    }
}

#[cfg(test)]
mod dev_command_tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn dev_watches_backend_only_with_the_flag() {
        let plain = Cli::try_parse_from(["xtask", "dev"]).expect("parse dev");
        assert!(matches!(plain.cmd, Cmd::Dev { watch: false }));

        let watching = Cli::try_parse_from(["xtask", "dev", "--watch"]).expect("parse dev --watch");
        assert!(matches!(watching.cmd, Cmd::Dev { watch: true }));
    }

    #[test]
    fn listening_detects_a_bound_rust_server() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind probe port");
        let addr = listener.local_addr().expect("probe address");
        assert!(listening(addr));
    }

    #[test]
    fn rust_server_command_enables_development_cors() {
        let root = Path::new("workspace");
        let server = rust_server_command(root, None);

        assert_eq!(server.get_program(), "cargo");
        assert_eq!(server.get_current_dir(), Some(root));
        assert_eq!(
            server.get_args().collect::<Vec<_>>(),
            ["run", "-p", "sdrmm", "--", "--dev-cors"]
        );
    }

    #[test]
    fn rust_server_command_builds_and_runs_against_the_bundled_media() {
        let media = Path::new("workspace/.media/host");
        let server = rust_server_command(Path::new("workspace"), Some(media));
        let env: Vec<_> = server.get_envs().collect();

        assert!(env.contains(&(OsStr::new("FFMPEG_DIR"), Some(media.as_os_str()))));
        assert_eq!(
            env.iter().any(|(key, _)| *key == "LD_LIBRARY_PATH"),
            cfg!(target_os = "linux")
        );
        assert_eq!(
            env.iter().any(|(key, _)| *key == "DYLD_LIBRARY_PATH"),
            cfg!(target_os = "macos")
        );
    }

    #[test]
    fn a_prebuilt_smoke_server_runs_against_the_media_it_unpacked() {
        let root = tempfile::tempdir().expect("root");
        let root = root.path();
        let archive = root.join("archive");
        let triple = xtask_release::media::host_triple().expect("host triple");
        let packed = archive.join(MEDIA_DIR).join(&triple);
        std::fs::create_dir_all(packed.join("lib")).expect("media dir");
        std::fs::write(packed.join("sdrmm-build.txt"), "").expect("build stamp");
        std::fs::create_dir_all(archive.join(RECORDINGS_DIR)).expect("recordings");
        std::fs::write(archive.join(server_binary()), "").expect("server");

        let server = unpack_smoke(root, &archive, &root.join("scratch")).expect("unpack");
        let env = smoke_env(root, Some(&server)).expect("env");

        let media = root.join(".media").join(triple);
        assert!(env.contains(&("FFMPEG_DIR", media.to_string_lossy().into_owned())));
        assert!(env.contains(&("E2E_SERVER", server.to_string_lossy().into_owned())));
    }

    #[test]
    fn backend_change_filter_accepts_only_watched_build_inputs() {
        let root = Path::new("/workspace");
        for path in [
            "/workspace/Cargo.toml",
            "/workspace/Cargo.lock",
            "/workspace/crates/server/src/lib.rs",
            "/workspace/apps/sdrmm/src/main.rs",
        ] {
            let event = Event::new(EventKind::Any).add_path(path.into());
            assert!(is_backend_change(root, &event), "ignored {path}");
        }

        for path in [
            "/workspace/README.md",
            "/workspace/web/src/App.tsx",
            "/workspace/xtask/src/main.rs",
        ] {
            let event = Event::new(EventKind::Any).add_path(path.into());
            assert!(!is_backend_change(root, &event), "accepted {path}");
        }
    }

    #[test]
    fn backend_change_filter_ignores_file_access() {
        use notify::event::AccessKind;

        let event = Event::new(EventKind::Access(AccessKind::Any))
            .add_path("/workspace/crates/server/src/lib.rs".into());
        assert!(!is_backend_change(Path::new("/workspace"), &event));
    }
}

fn check(root: &Path) -> Result<()> {
    architecture::check(root)?;
    units::check(root)?;
    check_toolchain_pins(root)?;
    check_plugin_sdk_tag(root)?;
    check_fuzz_patch(root)?;
    comments::check(root)?;
    size::check(root)?;
    check_windows_rs_alignment(root)?;
    check_baked_in_fixtures(root)?;
    ios::check(root)?;
    xtask_release::changeset::check(root)?;
    run("cargo", &["fmt", "--all", "--", "--check"], root)?;

    ensure_web_deps(root)?;
    run(PNPM, &["--dir", "web", "exec", "biome", "ci", "."], root)?;
    run(PNPM, &["--dir", "web", "lint"], root)?;
    run(PNPM, &["--dir", "web", "typecheck"], root)?;
    run(PNPM, &["--dir", "site", "exec", "biome", "ci", "."], root)?;
    run(PNPM, &["--dir", "site", "typecheck"], root)?;

    run(
        "cargo",
        &[
            "clippy",
            "--workspace",
            "--exclude",
            "sdrmm-desktop",
            "--exclude",
            "sdrmm-receiver",
            "--exclude",
            "sdrmm-lite",
            "--exclude",
            "sdrmm-tui",
            "--all-targets",
            "--features",
            generators::ALL_FEATURES,
            "--",
            "-D",
            "warnings",
        ],
        root,
    )?;
    run(
        "cargo",
        &["check", "-p", "sdrmm", "--no-default-features"],
        root,
    )?;
    run(
        "cargo",
        &["check", "-p", "sdrmm", "--features", "dvsi"],
        root,
    )?;
    check_fuzz_targets(root)?;
    run(
        "cargo",
        &[
            "check",
            "-p",
            "sdrmm",
            &release_features()[0],
            &release_features()[1],
            &release_features()[2],
        ],
        root,
    )?;

    check_web_bundle(root)?;

    openapi_typescript(root)?;
    run("git", &["diff", "--exit-code", "--", SCHEMA], root)
        .context("codegen drift: regenerate with `cargo xtask codegen` and commit")?;

    licenses::run(root, PNPM)?;
    run(
        "git",
        &[
            "diff",
            "--exit-code",
            "--",
            licenses::NOTICES_JSON,
            licenses::NOTICES_MARKDOWN,
            licenses::MOBILE_NOTICES_JSON,
            licenses::ANDROID_NOTICES,
        ],
        root,
    )
    .context("notices drift: regenerate with `cargo xtask licenses` and commit")?;
    println!("check: all gates green");
    Ok(())
}

/// The fuzz crate sits outside the workspace, so nothing else compiles it before the nightly
/// fuzz jobs. It shares the workspace target dir to reuse the dependencies built above.
fn check_fuzz_targets(root: &Path) -> Result<()> {
    let target = target_dir(root);
    run(
        "cargo",
        &[
            "clippy",
            "--manifest-path",
            "fuzz/Cargo.toml",
            "--target-dir",
            utf8(&target)?,
            "--bins",
            "--",
            "-D",
            "warnings",
        ],
        root,
    )
}

/// Bundles the UI outside `web/dist`: the server's build script watches that directory, so
/// rewriting it would rebuild the server on the next cargo command. `tsc` already ran.
fn check_web_bundle(root: &Path) -> Result<()> {
    let out = target_dir(root).join("web-check");
    run(
        PNPM,
        &[
            "--dir",
            "web",
            "exec",
            "vite",
            "build",
            "--outDir",
            utf8(&out)?,
            "--emptyOutDir",
        ],
        root,
    )
}

fn check_toolchain_pins(root: &Path) -> Result<()> {
    let file = |rel: &str| -> Result<String> {
        std::fs::read_to_string(root.join(rel)).with_context(|| format!("read {rel}"))
    };
    let pin = |text: &str, open: &str, close: &str, rel: &str, what: &str| -> Result<String> {
        slice_between(text, open, close)
            .map(str::to_string)
            .with_context(|| format!("{rel} declares no {what} (looked for `{open}`)"))
    };

    let dockerfile = file("Dockerfile")?;
    let mut pnpm = vec![(
        "Dockerfile".to_string(),
        pin(&dockerfile, "pnpm@", "\n", "Dockerfile", "pnpm pin")?,
    )];
    for rel in [
        "web/package.json",
        "site/package.json",
        "codegen/package.json",
    ] {
        pnpm.push((
            rel.to_string(),
            pin(
                &file(rel)?,
                "\"packageManager\": \"pnpm@",
                "\"",
                rel,
                "packageManager pin",
            )?,
        ));
    }
    let mut node = vec![(
        "Dockerfile".to_string(),
        pin(
            &dockerfile,
            "FROM node:",
            "-slim",
            "Dockerfile",
            "node base image",
        )?,
    )];

    let action = ".github/actions/node/action.yml";
    node.push((
        action.to_string(),
        pin(
            &file(action)?,
            "node-version: ",
            "\n",
            action,
            "node-version",
        )?,
    ));

    let workers = "site/.node-version";
    node.push((workers.to_string(), file(workers)?.trim().to_string()));

    agree("pnpm", &pnpm)?;
    agree("the Node major", &node)?;
    check_container_features(&dockerfile)?;
    check_ndk_pin(root)?;
    check_cef_pin(root)
}

/// The container image ships the release backends, so its `FEATURES` default is the release list.
fn check_container_features(dockerfile: &str) -> Result<()> {
    let features = slice_between(dockerfile, "ARG FEATURES=", "\n")
        .context("Dockerfile declares no `ARG FEATURES=`")?;
    let release = release_features();
    let pins = [
        ("release_features()".to_string(), release[2].clone()),
        ("Dockerfile".to_string(), features.to_string()),
    ];
    agree("the release features", &pins)
}

const PLUGIN_DOCS: &str = "docs/develop/plugins.md";
const PLUGIN_ABI: &str = "crates/wire/src/plugin.rs";

/// The plugin quick start builds against a tagged SDK and the host loads one ABI, so the tag
/// must build the ABI of the newest release. An ABI no release has yet is not held to it, so
/// the change that bumps the ABI can land before its release.
fn check_plugin_sdk_tag(root: &Path) -> Result<()> {
    let docs = std::fs::read_to_string(root.join(PLUGIN_DOCS))
        .with_context(|| format!("read {PLUGIN_DOCS}"))?;
    let pins: Vec<(String, String)> = sdk_tags(&docs)
        .into_iter()
        .map(|tag| (PLUGIN_DOCS.to_owned(), tag.to_owned()))
        .collect();
    ensure!(!pins.is_empty(), "{PLUGIN_DOCS} names no SDK tag");
    agree("the plugin SDK tag", &pins)?;
    let pinned = &pins[0].1;
    let newest = newest_release(root)?;
    let (built, loaded) = (abi_at(root, pinned)?, abi_at(root, &newest)?);
    ensure!(
        built == loaded,
        "{PLUGIN_DOCS} builds plugins against {pinned}, whose SDK has ABI {built}, but {newest} \
         loads ABI {loaded} only. Point it at {newest}."
    );
    Ok(())
}

fn sdk_tags(docs: &str) -> Vec<&str> {
    ["--tag ", "sdrmm_tag=", "tag = \""]
        .into_iter()
        .flat_map(|marker| docs.split(marker).skip(1))
        .filter_map(|rest| {
            rest.split(|c: char| !(c.is_ascii_alphanumeric() || c == '.'))
                .next()
        })
        .filter(|tag| is_release_tag(tag))
        .collect()
}

fn is_release_tag(tag: &str) -> bool {
    tag.strip_prefix('v').is_some_and(|version| {
        version
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
    })
}

fn newest_release(root: &Path) -> Result<String> {
    git(root, &["tag", "--list", "v*", "--sort=-v:refname"])?
        .lines()
        .find(|tag| is_release_tag(tag))
        .map(str::to_owned)
        .context("no release tag: fetch them with `git fetch --tags`")
}

fn abi_at(root: &Path, tag: &str) -> Result<u32> {
    let spec = format!("{tag}:{PLUGIN_ABI}");
    let source = git(root, &["show", spec.as_str()])?;
    abi_version(&source).with_context(|| format!("{PLUGIN_ABI} at {tag} declares no ABI_VERSION"))
}

fn abi_version(source: &str) -> Option<u32> {
    slice_between(source, "ABI_VERSION: u32 = ", ";")?
        .parse()
        .ok()
}

fn git(root: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .with_context(|| format!("git {}", args.join(" ")))?;
    ensure!(
        out.status.success(),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&out.stderr).trim()
    );
    String::from_utf8(out.stdout).context("git output is not UTF-8")
}

#[cfg(test)]
mod plugin_tag_tests {
    use super::*;

    fn git_in(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .current_dir(dir)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    fn release(dir: &Path, tag: &str, abi: u32) {
        let source = dir.join(PLUGIN_ABI);
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::write(source, format!("pub const ABI_VERSION: u32 = {abi};\n")).unwrap();
        git_in(dir, &["add", "."]);
        git_in(dir, &["commit", "--quiet", "-m", tag]);
        git_in(dir, &["tag", tag]);
    }

    fn docs(dir: &Path, tag: &str) {
        let docs = dir.join(PLUGIN_DOCS);
        std::fs::create_dir_all(docs.parent().unwrap()).unwrap();
        let text = format!(
            "cargo generate --tag {tag} crates/plugin-example --define sdrmm_tag={tag}\n\
             `sdrmm-plugin = {{ git = \"x\", tag = \"{tag}\" }}`\n"
        );
        std::fs::write(docs, text).unwrap();
    }

    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        git_in(dir.path(), &["init", "--quiet"]);
        release(dir.path(), "v1.9.0", 1);
        release(dir.path(), "v1.10.0", 5);
        dir
    }

    #[test]
    fn docs_that_build_the_newest_release_abi_pass() {
        let dir = repo();
        docs(dir.path(), "v1.10.0");
        check_plugin_sdk_tag(dir.path()).unwrap();
    }

    #[test]
    fn docs_that_build_an_older_abi_fail() {
        let dir = repo();
        docs(dir.path(), "v1.9.0");
        let error = check_plugin_sdk_tag(dir.path()).unwrap_err().to_string();
        assert!(error.contains("ABI 1"), "{error}");
        assert!(error.contains("v1.10.0"), "{error}");
    }

    #[test]
    fn tags_come_from_cargo_generate_and_the_dependency_line() {
        let text = "--tag v2.5.1 x --define sdrmm_tag=v2.5.1\ntag = \"v2.5.1\" }\n--tag <name>\n";
        assert_eq!(sdk_tags(text), ["v2.5.1", "v2.5.1", "v2.5.1"]);
    }

    #[test]
    fn only_plain_versions_are_releases() {
        assert!(is_release_tag("v2.5.1"));
        assert!(!is_release_tag("v2.5.1-rc.1"));
        assert!(!is_release_tag("v"));
        assert!(!is_release_tag("ios-1.0"));
    }

    #[test]
    fn the_abi_is_read_from_the_wire_constant() {
        assert_eq!(abi_version("pub const ABI_VERSION: u32 = 5;\n"), Some(5));
        assert_eq!(abi_version("pub const OTHER: u32 = 5;\n"), None);
    }
}

const FUZZ_MANIFEST: &str = "fuzz/Cargo.toml";

/// The fuzz crate is a workspace of its own, so the root's `[patch]` does not reach it. It
/// carries the same rustfft fork, or the fuzzers exercise an FFT the product does not ship.
fn check_fuzz_patch(root: &Path) -> Result<()> {
    let mut pins = Vec::new();
    for rel in ["Cargo.toml", FUZZ_MANIFEST] {
        let manifest =
            std::fs::read_to_string(root.join(rel)).with_context(|| format!("read {rel}"))?;
        let patch =
            rustfft_patch(&manifest).with_context(|| format!("{rel} patches no rustfft"))?;
        pins.push((rel.to_owned(), patch.to_owned()));
    }
    agree("the rustfft fork", &pins)
}

fn rustfft_patch(manifest: &str) -> Option<&str> {
    manifest
        .split_once("[patch.crates-io]")?
        .1
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("rustfft "))
}

#[cfg(test)]
mod fuzz_patch_tests {
    use super::*;

    #[test]
    fn the_fuzz_crate_builds_the_shipped_rustfft() {
        check_fuzz_patch(&root()).unwrap();
    }

    #[test]
    fn the_patch_is_read_from_the_patch_table() {
        let manifest = "[workspace.dependencies]\nrustfft = \"6\"\n\n[patch.crates-io]\n\
                        rustfft = { git = \"x\", rev = \"a\" }\n";
        assert_eq!(
            rustfft_patch(manifest),
            Some("rustfft = { git = \"x\", rev = \"a\" }")
        );
        assert_eq!(rustfft_patch("rustfft = \"6\"\n"), None);
    }
}

const NIX_PACKAGE: &str = "packaging/nix/package.nix";

/// Nix pins the CEF archive by hash, so a `cef` bump in Cargo.lock has to bring it along.
fn check_cef_pin(root: &Path) -> Result<()> {
    let lock = std::fs::read_to_string(root.join("Cargo.lock")).context("read Cargo.lock")?;
    let nix = std::fs::read_to_string(root.join(NIX_PACKAGE))
        .with_context(|| format!("read {NIX_PACKAGE}"))?;
    let pinned = slice_between(&nix, "cefVersion = \"", "\"")
        .with_context(|| format!("{NIX_PACKAGE} declares no cefVersion"))?;
    agree(
        "the CEF build",
        &[
            (
                "Cargo.lock".to_owned(),
                xtask_release::desktop::cef_version(&lock)?.to_owned(),
            ),
            (NIX_PACKAGE.to_owned(), pinned.to_owned()),
        ],
    )
}

const ANDROID_PROPERTIES: &str = "apps/android/gradle.properties";
const NDK_PACKAGE_PIN: &str = "xtask/src/mobile.rs";
const NDK_DOCS_PIN: &str = "docs/develop/phone-apps.md";

fn check_ndk_pin(root: &Path) -> Result<()> {
    let read = |rel: &str| -> Result<String> {
        std::fs::read_to_string(root.join(rel)).with_context(|| format!("read {rel}"))
    };
    let declared = slice_between(&read(ANDROID_PROPERTIES)?, "sdrmm.ndkVersion=", "\n")
        .map(str::to_owned)
        .with_context(|| format!("{ANDROID_PROPERTIES} declares no sdrmm.ndkVersion"))?;
    let package = slice_between(&read(NDK_PACKAGE_PIN)?, "NDK_PACKAGE: &str = \"ndk;", "\"")
        .map(str::to_owned)
        .with_context(|| format!("{NDK_PACKAGE_PIN} declares no NDK_PACKAGE"))?;

    let mut pins = vec![
        (ANDROID_PROPERTIES.to_owned(), declared),
        (NDK_PACKAGE_PIN.to_owned(), package),
    ];
    let docs = read(NDK_DOCS_PIN)?;
    let documented = ndk_revisions(&docs);
    ensure!(
        !documented.is_empty(),
        "{NDK_DOCS_PIN} names no NDK revision, so nobody can set up a phone build"
    );
    pins.extend(
        documented
            .into_iter()
            .map(|revision| (NDK_DOCS_PIN.to_owned(), revision)),
    );
    agree("the Android NDK revision", &pins)
}

fn ndk_revisions(text: &str) -> Vec<String> {
    ["ndk;", "ndk/"]
        .iter()
        .flat_map(|marker| text.split(marker).skip(1))
        .map(|rest| {
            rest.chars()
                .take_while(|c| c.is_ascii_digit() || *c == '.')
                .collect::<String>()
        })
        .filter(|revision| !revision.is_empty())
        .collect()
}

#[cfg(test)]
mod ndk_pin_tests {
    use super::*;

    fn tree(properties: &str, package: &str, docs: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (rel, body) in [
            (
                ANDROID_PROPERTIES,
                format!("sdrmm.ndkVersion={properties}\n"),
            ),
            (
                NDK_PACKAGE_PIN,
                format!("pub(crate) const NDK_PACKAGE: &str = \"ndk;{package}\";\n"),
            ),
            (NDK_DOCS_PIN, format!("sdkmanager \"ndk;{docs}\"\n")),
        ] {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        }
        dir
    }

    #[test]
    fn the_tree_pins_one_ndk_revision() {
        check_ndk_pin(&root()).unwrap();
    }

    #[test]
    fn the_tree_agrees_on_pnpm_and_the_node_major() {
        check_toolchain_pins(&root()).unwrap();
    }

    #[test]
    fn a_container_on_the_release_backends_passes() {
        check_container_features(&format!("ARG FEATURES={}\n", release_features()[2])).unwrap();
    }

    #[test]
    fn a_container_that_drops_a_release_backend_fails() {
        let error = check_container_features("ARG FEATURES=soapy\n")
            .unwrap_err()
            .to_string();
        assert!(error.contains("the release features"), "{error}");
        assert!(error.contains("Dockerfile"), "{error}");
    }

    #[test]
    fn revisions_come_from_sdkmanager_names_and_paths() {
        let text = "sdkmanager \"ndk;30.0.1\"\nANDROID_NDK_HOME=$HOME/ndk/30.0.1\nndk/notes\n";
        assert_eq!(ndk_revisions(text), ["30.0.1", "30.0.1"]);
    }

    #[test]
    fn a_revision_that_drifted_in_the_docs_fails() {
        let dir = tree("30.0.1", "30.0.1", "29.0.1");
        let error = check_ndk_pin(dir.path()).unwrap_err().to_string();
        assert!(error.contains("the Android NDK revision"), "{error}");
        assert!(error.contains(NDK_DOCS_PIN), "{error}");
    }

    #[test]
    fn a_revision_that_drifted_in_the_build_tooling_fails() {
        let dir = tree("30.0.1", "28.0.1", "30.0.1");
        let error = check_ndk_pin(dir.path()).unwrap_err().to_string();
        assert!(error.contains(NDK_PACKAGE_PIN), "{error}");
    }
}

fn check_windows_rs_alignment(root: &Path) -> Result<()> {
    let lock = std::fs::read_to_string(root.join("Cargo.lock")).context("read Cargo.lock")?;
    let (Some(hal), Some(allocator)) = (
        locked_dependency(&lock, "wgpu-hal", "windows"),
        locked_dependency(&lock, "gpu-allocator", "windows"),
    ) else {
        return Ok(());
    };
    ensure!(
        hal == allocator,
        "Cargo.lock resolves gpu-allocator against windows {allocator} and wgpu-hal against \
         windows {hal}: wgpu-hal's dx12 backend cannot compile against the pair. Point \
         gpu-allocator's `dependencies` entry in Cargo.lock at `windows {hal}`."
    );
    Ok(())
}

fn locked_dependency(lock: &str, package: &str, dependency: &str) -> Option<String> {
    let entry = locked_package(lock, package)?
        .lines()
        .map(|line| line.trim().trim_end_matches(',').trim_matches('"'))
        .find(|entry| *entry == dependency || entry.starts_with(&format!("{dependency} ")))?;
    match entry.split_once(' ') {
        Some((_, version)) => Some(version.to_string()),
        None => locked_package(lock, dependency)
            .and_then(|block| slice_between(block, "\nversion = \"", "\""))
            .map(str::to_string),
    }
}

fn locked_package<'a>(lock: &'a str, package: &str) -> Option<&'a str> {
    lock.split("[[package]]")
        .find(|block| block.starts_with(&format!("\nname = \"{package}\"\n")))
}

fn check_baked_in_fixtures(root: &Path) -> Result<()> {
    let tracked = tracked_files(root)?;
    let mut sources = Vec::new();
    for dir in ["crates", "apps", "xtask"] {
        sources.extend(sources::files(&root.join(dir), &["rs"])?);
    }
    for source in sources {
        let text = std::fs::read_to_string(&source)
            .with_context(|| format!("read {}", source.display()))?;
        for baked in baked_includes(&text) {
            if let Some(rel) = untracked_bakes(root, &source, &baked, &tracked)?.first() {
                bail!(
                    "{} bakes in {rel}, which git does not track: the build only works where \
                     that file was generated. Commit it with `git add -f {rel}` (and say why in \
                     fixtures/README.md), or point the test at a fixture it generates itself.",
                    source.display()
                );
            }
        }
    }
    Ok(())
}

fn tracked_files(root: &Path) -> Result<HashSet<String>> {
    let out = Command::new("git")
        .args(["ls-files", "-z"])
        .current_dir(root)
        .output()
        .context("git ls-files")?;
    ensure!(
        out.status.success(),
        "git ls-files failed with {}",
        out.status
    );
    Ok(out
        .stdout
        .split(|&byte| byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .collect())
}

/// A fixture a source bakes in: one literal path, or a `concat!` whose first literal names the
/// directory and whose last literal, when it ends the call, names the file suffix.
#[derive(Debug, PartialEq, Eq)]
enum Baked<'a> {
    File(&'a str),
    Pattern { prefix: &'a str, suffix: &'a str },
}

impl Baked<'_> {
    fn path(&self) -> &str {
        match self {
            Self::File(path) | Self::Pattern { prefix: path, .. } => path,
        }
    }
}

fn baked_includes(text: &str) -> Vec<Baked<'_>> {
    ["include_bytes!(", "include_str!("]
        .into_iter()
        .flat_map(|call| text.split(call).skip(1))
        .filter_map(|rest| {
            let rest = rest.trim_start();
            if let Some(args) = rest.strip_prefix("concat!(") {
                concat_pattern(args)
            } else {
                string_literal(rest).map(Baked::File)
            }
        })
        .filter(|baked| baked.path().contains("fixtures/"))
        .collect()
}

fn concat_pattern(args: &str) -> Option<Baked<'_>> {
    let args: Vec<&str> = args
        .split_once(')')?
        .0
        .split(',')
        .map(str::trim)
        .filter(|arg| !arg.is_empty())
        .collect();
    let prefix = string_literal(args.first().copied()?)?;
    let suffix = if let [_, .., last] = args.as_slice() {
        string_literal(last).unwrap_or_default()
    } else {
        ""
    };
    Some(Baked::Pattern { prefix, suffix })
}

fn string_literal(text: &str) -> Option<&str> {
    Some(text.strip_prefix('"')?.split_once('"')?.0)
}

/// The root-relative paths `baked` reaches that git does not track. A pattern reaches every
/// file in its directory that matches it, so a capture whose name `concat!` builds is caught.
fn untracked_bakes(
    root: &Path,
    source: &Path,
    baked: &Baked<'_>,
    tracked: &HashSet<String>,
) -> Result<Vec<String>> {
    let (prefix, suffix) = match baked {
        Baked::File(path) => {
            let rel = baked_path(root, source, path);
            if tracked.contains(&rel) {
                return Ok(Vec::new());
            }
            return Ok(vec![rel]);
        }
        Baked::Pattern { prefix, suffix } => (*prefix, *suffix),
    };
    let (dir, stem) = prefix.rsplit_once('/').unwrap_or(("", prefix));
    let dir_rel = baked_path(root, source, dir);
    let entries = match std::fs::read_dir(root.join(&dir_rel)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error).with_context(|| format!("read {dir_rel}")),
    };
    let mut untracked = Vec::new();
    for entry in entries {
        let entry = entry.with_context(|| format!("read {dir_rel}"))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let rel = format!("{dir_rel}/{name}");
        if name.starts_with(stem)
            && name.ends_with(suffix)
            && entry.path().is_file()
            && !tracked.contains(&rel)
        {
            untracked.push(rel);
        }
    }
    untracked.sort();
    Ok(untracked)
}

/// Where an `include_bytes!` path from `source` lands, relative to `root`, so a fixture
/// beside its test is checked where it lives and not under the root `fixtures/`.
fn baked_path(root: &Path, source: &Path, included: &str) -> String {
    let mut parts: Vec<String> = source
        .parent()
        .and_then(|dir| dir.strip_prefix(root).ok())
        .map_or_default(|dir| {
            dir.components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect()
        });
    for part in included.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            name => parts.push(name.to_owned()),
        }
    }
    parts.join("/")
}

#[cfg(test)]
mod baked_tests {
    use super::*;

    #[test]
    fn baked_path_resolves_from_the_source() {
        let root = Path::new("/repo");
        let source = root.join("crates/dsp/src/audio/speech/tests.rs");
        assert_eq!(
            baked_path(root, &source, "fixtures/tiny.bin"),
            "crates/dsp/src/audio/speech/fixtures/tiny.bin"
        );
        assert_eq!(
            baked_path(root, &source, "../../../../../fixtures/dab/a.bin"),
            "fixtures/dab/a.bin"
        );
    }

    #[test]
    fn baked_includes_read_both_macros_and_concat_built_names() {
        let text = "include_str!(\"../fixtures/a.txt\")\n\
                    include_bytes!(\n    \"../fixtures/b.bin\"\n)\n\
                    include_bytes!(concat!(\n    \"../fixtures/ism/\",\n\
                    $stem,\n    \".sigmf-data\"\n))\n\
                    include_bytes!(concat!(env!(\"OUT_DIR\"), \"/fixtures/x.gz\"))\n\
                    include_str!(\"data.json\")";
        assert_eq!(
            baked_includes(text),
            vec![
                Baked::File("../fixtures/b.bin"),
                Baked::Pattern {
                    prefix: "../fixtures/ism/",
                    suffix: ".sigmf-data",
                },
                Baked::File("../fixtures/a.txt"),
            ]
        );
    }

    #[test]
    fn an_untracked_capture_a_concat_path_reaches_is_caught() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let captures = root.join("fixtures/ism");
        std::fs::create_dir_all(&captures)?;
        for name in ["a.sigmf-data", "b.sigmf-data", "README.md"] {
            std::fs::write(captures.join(name), "")?;
        }
        let tracked = HashSet::from(["fixtures/ism/a.sigmf-data".to_owned()]);
        let source = root.join("crates/x/src/tests.rs");
        let pattern = Baked::Pattern {
            prefix: "../../../fixtures/ism/",
            suffix: ".sigmf-data",
        };
        assert_eq!(
            untracked_bakes(root, &source, &pattern, &tracked)?,
            vec!["fixtures/ism/b.sigmf-data"]
        );
        let committed = Baked::File("../../../fixtures/ism/a.sigmf-data");
        let listed = untracked_bakes(root, &source, &committed, &tracked)?;
        assert!(listed.is_empty());
        Ok(())
    }
}

fn slice_between<'a>(haystack: &'a str, open: &str, close: &str) -> Option<&'a str> {
    Some(haystack.split_once(open)?.1.split_once(close)?.0.trim())
}

fn agree(what: &str, pins: &[(String, String)]) -> Result<()> {
    let (canonical_at, canonical) = &pins[0];
    for (at, value) in pins {
        ensure!(
            value == canonical,
            "{what} is pinned to {canonical} in {canonical_at} but {value} in {at}. \
             These are updated by different tools and must be changed together."
        );
    }
    Ok(())
}

/// Tests, smoke runs and screenshots must not reach whatever `SoapySDR` a developer has
/// installed, so they are pointed at a library that cannot exist and find none.
const NO_SOAPY_RUNTIME: (&str, &str) = ("SDRMM_SOAPY_LIBRARY", "/nonexistent/libSoapySDR");
const NO_SOAPY_TARGET: &str = "target/no-soapy";

fn desktop(root: &Path, target: Option<&str>, bundles: Option<&str>, run: bool) -> Result<()> {
    if run {
        return xtask_release::desktop::run(root);
    }
    if let Some(bundles) = bundles {
        return xtask_release::desktop::package(root, target, bundles);
    }
    ensure_target(root, target)?;
    let cef = xtask_release::desktop::cef_path(root);
    let media = media_dir(root, target)?;
    let mut env = vec![("CEF_PATH", utf8(&cef)?.to_owned())];
    desktop_cargo(
        root,
        &["clippy", "--all-targets"],
        target,
        media.as_deref(),
        &env,
    )?;
    let triple = target.map_or_else(xtask_release::media::host_triple, |t| Ok(t.to_owned()))?;
    let media_lib: Vec<PathBuf> = media.iter().map(|dir| dir.join("lib")).collect();
    env.extend(xtask_release::desktop::cef_loader_path(
        root, &triple, &media_lib,
    )?);
    desktop_cargo(root, &["test"], target, media.as_deref(), &env)
}

fn desktop_cargo(
    root: &Path,
    step: &[&str],
    target: Option<&str>,
    media: Option<&Path>,
    env: &[(&str, String)],
) -> Result<()> {
    let features = release_features();
    let mut args = step.to_vec();
    args.extend([
        "-p",
        "sdrmm-desktop",
        &features[0],
        &features[1],
        &features[2],
    ]);
    if let Some(triple) = target {
        args.extend(["--target", triple]);
    }
    if step[0] == "clippy" {
        args.extend(["--", "-D", "warnings"]);
    }
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (*k, v.as_str())).collect();
    xtask_release::media::run_against_media_with(&args, root, media, &env)
}

fn perf(root: &Path) -> Result<()> {
    run(
        "cargo",
        &[
            "test",
            "-p",
            "sdrmm-dsp",
            "--release",
            "--test",
            "integration",
            "performance::",
        ],
        root,
    )?;
    run(
        "cargo",
        &[
            "test",
            "-p",
            "sdrmm-channels",
            "--release",
            "--test",
            "integration",
            "channel_perf::",
            "--",
            "--include-ignored",
            "--skip",
            "write_perf_baseline",
            "--test-threads=1",
        ],
        root,
    )?;
    let mut engine = vec![
        "test",
        "-p",
        "sdrmm-engine",
        "--no-default-features",
        "--release",
        "--lib",
        "--",
    ];
    engine.extend(ENGINE_PERF_TESTS.iter().map(|(filter, _)| *filter));
    engine.push("--test-threads=1");
    run("cargo", &engine, root)
}

const ENGINE_PERF_TESTS: &[(&str, &str)] = &[
    (
        "runtime::channel::tests",
        "crates/engine/src/runtime/channel.rs",
    ),
    ("capture_ring::tests", "crates/engine/src/capture_ring.rs"),
    ("publishing::tests", "crates/engine/src/publishing.rs"),
];

#[cfg(test)]
mod perf_tests {
    use super::*;

    #[test]
    fn every_engine_perf_filter_names_a_test_module_that_exists() {
        for (filter, path) in ENGINE_PERF_TESTS {
            let source = std::fs::read_to_string(root().join(path))
                .unwrap_or_else(|error| panic!("{filter} moved away from {path}: {error}"));
            assert!(
                source.contains("mod tests {"),
                "{path} no longer holds the {filter} module"
            );
        }
    }
}

/// CI splits the run so one runner builds and the others each run a slice of what it built.
#[derive(Subcommand)]
enum TestStep {
    /// Build every test, synthesize the fixtures and pack both into DIR.
    Archive { dir: PathBuf },
    /// Run one slice, such as `slice:2/4`, of what `archive` packed into DIR.
    Shard {
        dir: PathBuf,
        #[arg(long)]
        partition: String,
    },
    /// Run the web and site tests only.
    Web,
}

const TEST_ARCHIVE: &str = "tests.tar.zst";
/// Names the directory of prebuilt example plugins to the plugin tests.
const EXAMPLE_PLUGINS: &str = "SDRMM_EXAMPLE_PLUGINS";
const EXAMPLE_PLUGINS_DIR: &str = "example-plugins";
const MEDIA_DIR: &str = "media";
const RECORDINGS_DIR: &str = "recordings";
/// The desktop app links Chromium, which only `cargo xtask desktop` fetches and tests against.
/// The lite receivers stay out until they are published.
const TEST_TARGETS: [&str; 14] = [
    "--workspace",
    "--exclude",
    "sdrmm-desktop",
    "--exclude",
    "sdrmm-receiver",
    "--exclude",
    "sdrmm-lite",
    "--exclude",
    "sdrmm-tui",
    "--features",
    generators::ALL_FEATURES,
    "--lib",
    "--bins",
    "--tests",
];

/// Runs every workspace crate under nextest, which schedules all test binaries into one pool
/// rather than running them one at a time. The synthesized `SigMF` pairs come first because they
/// are never committed, so the tests that read them off disk have nothing to read until the
/// generator has run. The generator is built in the same cargo run as the tests: on its own,
/// cargo would resolve its features apart from theirs and compile the workspace twice. Benches
/// stay out rather than arriving with `--all-targets`: a `harness = false` target cannot answer
/// `--list`, and `cargo xtask check` clippies them.
fn test(root: &Path, step: Option<&TestStep>, no_fail_fast: bool) -> Result<()> {
    match step {
        None => {
            build_tests(root, false)?;
            with_env(&generator(root), &["fixtures"], root, &test_env(root)?)?;
            let plugins = target_dir(root).join(EXAMPLE_PLUGINS_DIR);
            build_example_plugins(root, &plugins)?;
            nextest(root, &workspace_run(no_fail_fast), &plugins)?;
            web_tests(root)
        }
        Some(TestStep::Archive { dir }) => archive_tests(root, dir),
        Some(TestStep::Shard { dir, partition }) => shard_tests(root, dir, partition),
        Some(TestStep::Web) => web_tests(root),
    }
}

fn test_env(root: &Path) -> Result<Vec<(&'static str, String)>> {
    let mut env = media_dir(root, None)?.map_or_default(|dir| media_env(&dir));
    env.push((NO_SOAPY_RUNTIME.0, NO_SOAPY_RUNTIME.1.to_owned()));
    Ok(env)
}

fn with_env(
    program: &str,
    args: &[&str],
    root: &Path,
    env: &[(&'static str, String)],
) -> Result<()> {
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (*k, v.as_str())).collect();
    run_with_env(program, args, root, &env)
}

fn build_tests(root: &Path, timings: bool) -> Result<()> {
    ensure_tool("nextest", "cargo-nextest")?;
    with_env("cargo", &test_build(timings), root, &test_env(root)?)
}

/// With `timings`, cargo reports in `target/cargo-timings` what each crate cost.
fn test_build(timings: bool) -> Vec<&'static str> {
    let mut args = vec!["build"];
    args.extend(TEST_TARGETS);
    if timings {
        args.push("--timings");
    }
    args
}

fn target_dir(root: &Path) -> PathBuf {
    let configured = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from);
    resolve_target_dir(root, configured)
}

/// Cargo runs in the workspace root, so a relative `CARGO_TARGET_DIR` is read from there.
fn resolve_target_dir(root: &Path, configured: Option<PathBuf>) -> PathBuf {
    match configured {
        Some(dir) if dir.is_absolute() => dir,
        Some(dir) => root.join(dir),
        None => root.join("target"),
    }
}

#[cfg(test)]
mod target_dir_tests {
    use super::*;

    #[test]
    fn a_relative_target_dir_is_read_from_the_workspace_root() {
        let root = Path::new("/repo");
        assert_eq!(
            resolve_target_dir(root, Some(PathBuf::from("tgt"))),
            PathBuf::from("/repo/tgt")
        );
        assert_eq!(
            resolve_target_dir(root, Some(PathBuf::from("/elsewhere"))),
            PathBuf::from("/elsewhere")
        );
        assert_eq!(
            resolve_target_dir(root, None),
            PathBuf::from("/repo/target")
        );
    }
}

fn generator(root: &Path) -> String {
    target_dir(root)
        .join("debug")
        .join(format!("xtask-gen{}", std::env::consts::EXE_SUFFIX))
        .display()
        .to_string()
}

fn workspace_run(no_fail_fast: bool) -> Vec<&'static str> {
    let mut args = TEST_TARGETS.to_vec();
    if no_fail_fast {
        args.push("--no-fail-fast");
    }
    args
}

#[cfg(test)]
mod test_command_tests {
    use super::*;

    #[test]
    fn a_run_past_failures_is_asked_for() {
        let Cmd::Test { no_fail_fast, .. } =
            Cli::try_parse_from(["xtask", "test", "--no-fail-fast"])
                .expect("parse test --no-fail-fast")
                .cmd
        else {
            panic!("not the test command");
        };
        assert!(workspace_run(no_fail_fast).contains(&"--no-fail-fast"));
        assert_eq!(workspace_run(false), TEST_TARGETS);
    }

    #[test]
    fn only_the_archive_build_is_timed() {
        assert!(test_build(true).contains(&"--timings"));
        assert!(!test_build(false).contains(&"--timings"));
    }
}

fn nextest(root: &Path, extra: &[&str], plugins: &Path) -> Result<()> {
    let mut args = vec!["nextest", "run"];
    args.extend(extra);
    let mut env = test_env(root)?;
    env.push((EXAMPLE_PLUGINS, utf8(plugins)?.to_owned()));
    with_env("cargo", &args, root, &env)
}

/// Builds the WASM example plugin and copies it, with the device example `build_tests` linked,
/// into `out`. Every test process loads these rather than running cargo on its own.
fn build_example_plugins(root: &Path, out: &Path) -> Result<()> {
    let wasm = "wasm32-unknown-unknown";
    run(
        "cargo",
        &[
            "build",
            "-p",
            "sdrmm-plugin-example",
            "--target",
            wasm,
            "--release",
        ],
        root,
    )?;
    let target = target_dir(root);
    place(
        &target.join(wasm).join("release/sdrmm_plugin_example.wasm"),
        &out.join("wasm"),
    )?;
    let device = format!(
        "{}sdrmm_device_plugin_example.{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_EXTENSION
    );
    place(&target.join("debug").join(device), &out.join("device"))
}

fn place(file: &Path, dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    let name = file.file_name().context("artifact without a name")?;
    std::fs::copy(file, dir.join(name)).with_context(|| format!("copy {}", file.display()))?;
    Ok(())
}

/// Packs beside the tests all that the shards and the smoke run would otherwise compile: xtask,
/// the server with the web UI inside, the media libraries, the example plugins and the fixtures.
fn archive_tests(root: &Path, dir: &Path) -> Result<()> {
    ensure_web_deps(root)?;
    run(PNPM, &["--dir", "web", "build"], root)?;
    build_tests(root, true)?;
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    build_example_plugins(root, &dir.join(EXAMPLE_PLUGINS_DIR))?;
    pack_runtime(root, dir)?;
    for (command, out) in [
        ("fixtures", "fixtures"),
        ("broadcast-fixtures", RECORDINGS_DIR),
    ] {
        with_env(
            &generator(root),
            &[command, "--out", utf8(&dir.join(out))?],
            root,
            &test_env(root)?,
        )?;
    }
    let mut args = vec!["nextest", "archive", "--archive-file"];
    let file = dir.join(TEST_ARCHIVE);
    args.push(utf8(&file)?);
    args.extend(TEST_TARGETS);
    with_env("cargo", &args, root, &test_env(root)?)
}

fn pack_runtime(root: &Path, dir: &Path) -> Result<()> {
    let built = target_dir(root).join("debug");
    place(&built.join(xtask_binary()), dir)?;
    place(&built.join(server_binary()), dir)?;
    if let Some(media) = media_dir(root, None)? {
        let name = media
            .file_name()
            .context("media directory without a name")?;
        copy_tree(&media, &dir.join(MEDIA_DIR).join(name))?;
    }
    Ok(())
}

/// The workspace test build relinks xtask, so the running binary's own path may already be gone.
fn xtask_binary() -> String {
    format!("xtask{}", std::env::consts::EXE_SUFFIX)
}

fn server_binary() -> String {
    format!("sdrmm{}", std::env::consts::EXE_SUFFIX)
}

/// Puts the media libraries `archive` packed where `media_dir` looks for them.
fn restore_media(root: &Path, dir: &Path) -> Result<()> {
    let packed = dir.join(MEDIA_DIR);
    if packed.is_dir() {
        copy_tree(&packed, &root.join(".media"))?;
    }
    Ok(())
}

fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to).with_context(|| format!("create {}", to.display()))?;
    for entry in std::fs::read_dir(from).with_context(|| format!("read {}", from.display()))? {
        let path = entry.context("read directory entry")?.path();
        let target = to.join(path.file_name().context("entry without a name")?);
        if path.is_dir() {
            copy_tree(&path, &target)?;
        } else {
            std::fs::copy(&path, &target).with_context(|| format!("copy {}", path.display()))?;
        }
    }
    Ok(())
}

fn shard_tests(root: &Path, dir: &Path, partition: &str) -> Result<()> {
    ensure_tool("nextest", "cargo-nextest")?;
    restore_media(root, dir)?;
    let fixtures = root.join("fixtures");
    for entry in std::fs::read_dir(dir.join("fixtures"))
        .with_context(|| format!("read {}", dir.display()))?
    {
        let from = entry.context("read archived fixture")?.path();
        let name = from.file_name().context("fixture without a name")?;
        std::fs::copy(&from, fixtures.join(name))
            .with_context(|| format!("restore {}", from.display()))?;
    }
    let file = dir.join(TEST_ARCHIVE);
    nextest(
        root,
        &[
            "--archive-file",
            utf8(&file)?,
            "--workspace-remap",
            utf8(root)?,
            "--partition",
            partition,
        ],
        &root.join(dir).join(EXAMPLE_PLUGINS_DIR),
    )
}

fn web_tests(root: &Path) -> Result<()> {
    ensure_web_deps(root)?;
    run(PNPM, &["--dir", "web", "test"], root)?;
    run(PNPM, &["--dir", "site", "test"], root)
}

fn ensure_tool(subcommand: &str, crate_name: &str) -> Result<()> {
    let installed = Command::new("cargo")
        .args([subcommand, "--version"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    ensure!(
        installed,
        "{crate_name} is missing: `cargo install --locked {crate_name}`"
    );
    Ok(())
}

fn host_target() -> Result<String> {
    let output = Command::new("rustc")
        .arg("-vV")
        .output()
        .context("failed to spawn `rustc`")?;
    let report = String::from_utf8(output.stdout).context("rustc -vV is not UTF-8")?;
    report
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .map(str::to_owned)
        .context("rustc -vV reported no host triple")
}

fn clang_runtime_dir() -> Result<PathBuf> {
    let output = Command::new("clang")
        .arg("-print-runtime-dir")
        .output()
        .context("failed to spawn `clang` (the sanitizer gate compiles the vendored C with it)")?;
    ensure!(output.status.success(), "`clang -print-runtime-dir` failed");
    let dir = PathBuf::from(
        String::from_utf8(output.stdout)
            .context("clang -print-runtime-dir is not UTF-8")?
            .trim(),
    );
    ensure!(
        dir.is_dir(),
        "clang has no sanitizer runtimes at {}",
        dir.display()
    );
    Ok(dir)
}

/// Rust links its own `AddressSanitizer` runtime through `-Zsanitizer`, but has no flag for
/// `UndefinedBehaviorSanitizer`, and `-nodefaultlibs` keeps clang from adding one at link time.
fn ubsan_runtime(dir: &Path, target: &str) -> Result<PathBuf> {
    let arch = target.split('-').next().unwrap_or_default();
    let names = if cfg!(target_os = "macos") {
        vec!["libclang_rt.ubsan_osx_dynamic.dylib".to_owned()]
    } else {
        vec![
            format!("libclang_rt.ubsan_standalone-{arch}.so"),
            "libclang_rt.ubsan_standalone.so".to_owned(),
            format!("libclang_rt.ubsan_standalone-{arch}.a"),
            "libclang_rt.ubsan_standalone.a".to_owned(),
        ]
    };
    names
        .iter()
        .map(|name| dir.join(name))
        .find(|path| path.is_file())
        .with_context(|| {
            format!(
                "no UndefinedBehaviorSanitizer runtime in {}: install the clang runtime package",
                dir.display()
            )
        })
}

/// The wall-clock gates read this and stop holding the decoders to real time, because
/// instrumentation costs several times the runtime. Every other assertion still runs.
const SANITIZED_CFG: &str = "--cfg=sanitized";
const NIGHTLY: &str = "+nightly";

/// The version-mismatch guard is off because Apple's clang emits a check that only its own
/// runtime answers, and the sanitized build links Rust's.
const ADDRESS_SANITIZER_CFLAGS: &str =
    "-fsanitize=address -mllvm -asan-guard-against-version-mismatch=0 -fno-omit-frame-pointer -g";

fn encoded_rustflags(flags: &[String]) -> String {
    flags.join("\u{1f}")
}

fn sanitize(root: &Path) -> Result<()> {
    let target = host_target()?;
    let runtime_dir = clang_runtime_dir()?;
    let ubsan = ubsan_runtime(&runtime_dir, &target)?;
    let args = [
        NIGHTLY,
        "test",
        "-p",
        "sdrmm-channels",
        "--target",
        target.as_str(),
        "--lib",
    ];

    let address = encoded_rustflags(&["-Zsanitizer=address".to_owned(), SANITIZED_CFG.to_owned()]);
    run_with_env(
        "cargo",
        &args,
        root,
        &[
            ("CARGO_TARGET_DIR", "target/sanitize-address"),
            ("CC", "clang"),
            ("CFLAGS", ADDRESS_SANITIZER_CFLAGS),
            ("CARGO_ENCODED_RUSTFLAGS", &address),
        ],
    )?;

    let link = encoded_rustflags(&[
        format!("-Clink-arg={}", ubsan.display()),
        format!("-Clink-arg=-Wl,-rpath,{}", runtime_dir.display()),
        SANITIZED_CFG.to_owned(),
    ]);
    run_with_env(
        "cargo",
        &args,
        root,
        &[
            ("CARGO_TARGET_DIR", "target/sanitize-undefined"),
            ("CC", "clang"),
            (
                "CFLAGS",
                "-fsanitize=undefined -fno-sanitize-recover=undefined -fno-omit-frame-pointer -g",
            ),
            ("CARGO_ENCODED_RUSTFLAGS", &link),
        ],
    )
}

const FUZZ_TARGETS: [&str; 11] = [
    "acars_text",
    "channel_chain",
    "channel_settings",
    "cpdlc",
    "cps_image",
    "dv_voice",
    "iqlink_header",
    "media_bitstream",
    "net_radio_proto",
    "recorder_import",
    "workspace_import",
];
const FUZZ_MEMORY_MB: u32 = 8_192;
/// Catches a parser whose work outgrows its input, which libFuzzer lets run for 20 minutes.
const FUZZ_TIMEOUT: &str = "-timeout=120";

fn fuzz_targets(target: Option<&str>) -> Result<Vec<&str>> {
    let Some(name) = target else {
        return Ok(FUZZ_TARGETS.to_vec());
    };
    ensure!(
        FUZZ_TARGETS.contains(&name),
        "unknown fuzz target `{name}`, expected one of: {}",
        FUZZ_TARGETS.join(", ")
    );
    Ok(vec![name])
}

#[cfg(test)]
mod fuzz_tests {
    use super::*;

    #[test]
    fn fuzz_targets_are_the_bins_of_the_fuzz_crate() {
        let path = root().join("fuzz/Cargo.toml");
        let manifest = std::fs::read_to_string(path).expect("fuzz manifest");
        let bins: Vec<&str> = manifest
            .split("[[bin]]")
            .skip(1)
            .filter_map(|bin| slice_between(bin, "name = \"", "\""))
            .collect();
        assert_eq!(bins, FUZZ_TARGETS);
    }
}

/// Fuzzes on the host triple: cargo-fuzz otherwise defaults to the triple its own binary was
/// built for, and the prebuilt one is a musl static build that no sanitizer can link against.
/// The memory budget is split across workers because each holds its own copy of the corpus and
/// of the target's state, so the runner's memory caps it rather than any one input. The targets
/// link the media libraries, so they run in the tests' environment.
fn fuzz(root: &Path, target: Option<&str>, seconds: u64, jobs: u8, minimize: bool) -> Result<()> {
    ensure_tool("fuzz", "cargo-fuzz")?;
    generators::run(root, &["fuzz-seeds"])?;
    let host = host_target()?;
    let budget = format!("-max_total_time={seconds}");
    let workers = jobs.to_string();
    let rss = format!("-rss_limit_mb={}", FUZZ_MEMORY_MB / u32::from(jobs.max(1)));
    let env = test_env(root)?;
    for name in fuzz_targets(target)? {
        if minimize {
            with_env(
                "cargo",
                &[NIGHTLY, "fuzz", "cmin", "--target", &host, name],
                root,
                &env,
            )?;
            continue;
        }
        with_env(
            "cargo",
            &[
                NIGHTLY,
                "fuzz",
                "run",
                "--target",
                &host,
                "--jobs",
                &workers,
                name,
                "--",
                &budget,
                &rss,
                FUZZ_TIMEOUT,
            ],
            root,
            &env,
        )?;
    }
    Ok(())
}

fn audit(root: &Path) -> Result<()> {
    ensure_tool("deny", "cargo-deny")?;
    run("cargo", &["deny", "check", "advisories"], root)
}

/// Playwright starts the server with `cargo run -p sdrmm` under a fixed webServer timeout, and
/// that binary pulls in the hardware and GPU features nothing else in the gate builds: a cold
/// cache turns the launch into a full rebuild and the timeout fires before the port opens.
fn build_smoke_server(root: &Path) -> Result<()> {
    run("cargo", &["build", "-p", "sdrmm"], root)
}

fn smoke(root: &Path, prebuilt: Option<&Path>) -> Result<()> {
    ensure_web_deps(root)?;
    let scratch = root.join("web/.e2e-tmp");
    if scratch.exists() {
        std::fs::remove_dir_all(&scratch)
            .with_context(|| format!("remove {}", scratch.display()))?;
    }
    let recordings = scratch.join(RECORDINGS_DIR);
    let server = if let Some(dir) = prebuilt {
        Some(unpack_smoke(root, &root.join(dir), &recordings)?)
    } else {
        build_smoke(root, &recordings)?;
        None
    };
    with_env(
        PNPM,
        &["--dir", "web", "exec", "playwright", "test"],
        root,
        &smoke_env(root, server.as_deref())?,
    )
}

/// Read only once `unpack_smoke` has restored the media libraries, or the server cannot load them.
fn smoke_env(root: &Path, server: Option<&Path>) -> Result<Vec<(&'static str, String)>> {
    let mut env = test_env(root)?;
    env.push(("E2E_PREBUILT", "1".to_owned()));
    if let Some(server) = server {
        env.push(("E2E_SERVER", utf8(server)?.to_owned()));
    }
    Ok(env)
}

fn build_smoke(root: &Path, recordings: &Path) -> Result<()> {
    run(PNPM, &["--dir", "web", "build"], root)?;
    run(
        "cargo",
        &[
            "build",
            "-p",
            "sdrmm",
            "--no-default-features",
            "--target-dir",
            NO_SOAPY_TARGET,
        ],
        root,
    )?;
    generators::run(root, &["broadcast-fixtures", "--out", utf8(recordings)?])
}

fn unpack_smoke(root: &Path, dir: &Path, recordings: &Path) -> Result<PathBuf> {
    restore_media(root, dir)?;
    copy_tree(&dir.join(RECORDINGS_DIR), recordings)?;
    let server = dir.join(server_binary());
    make_executable(&server)?;
    Ok(server)
}

/// A downloaded artifact loses its file modes.
#[cfg(unix)]
fn make_executable(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
        .with_context(|| format!("make {} executable", path.display()))
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) -> Result<()> {
    Ok(())
}

fn screenshots(root: &Path) -> Result<()> {
    ensure_web_deps(root)?;
    build_smoke_server(root)?;
    let out = root.join("assets/screenshots");
    let docs_out = root.join("site/public/docs/screens");
    std::fs::create_dir_all(&out).context("create screenshot directory")?;
    std::fs::create_dir_all(&docs_out).context("create docs screenshot directory")?;
    run_with_env(
        PNPM,
        &[
            "--dir",
            "web",
            "exec",
            "playwright",
            "test",
            "--config",
            "playwright.screenshots.config.ts",
        ],
        root,
        &[NO_SOAPY_RUNTIME],
    )?;
    for entry in std::fs::read_dir(&out).context("read screenshot directory")? {
        let path = entry?.path();
        let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
            continue;
        };
        if name.ends_with("-dark.png") {
            std::fs::copy(&path, docs_out.join(name))
                .with_context(|| format!("copy {} into docs screens", path.display()))?;
        }
    }
    println!("wrote {} and {}", out.display(), docs_out.display());
    Ok(())
}

#[cfg(test)]
mod lock_tests {
    use super::*;

    const LOCK: &str = r#"# This file is automatically @generated by Cargo.

[[package]]
name = "gpu-allocator"
version = "0.28.0"
dependencies = [
 "log",
 "windows 0.62.2",
]

[[package]]
name = "wgpu-hal"
version = "30.0.0"
dependencies = [
 "naga",
 "windows 0.62.2",
 "windows-core 0.62.2",
]

[[package]]
name = "tao"
version = "0.35.3"
dependencies = [
 "windows",
]

[[package]]
name = "windows"
version = "0.61.3"
"#;

    #[test]
    fn reads_the_version_a_duplicated_dependency_resolves_to() {
        assert_eq!(
            locked_dependency(LOCK, "wgpu-hal", "windows").as_deref(),
            Some("0.62.2")
        );
    }

    #[test]
    fn falls_back_to_the_package_entry_when_the_name_stands_alone() {
        assert_eq!(
            locked_dependency(LOCK, "tao", "windows").as_deref(),
            Some("0.61.3")
        );
    }

    #[test]
    fn a_prefix_of_another_crate_name_is_not_a_match() {
        assert_eq!(
            locked_dependency(LOCK, "wgpu-hal", "windows-core").as_deref(),
            Some("0.62.2")
        );
        assert_eq!(locked_dependency(LOCK, "gpu-allocator", "ash"), None);
        assert_eq!(locked_dependency(LOCK, "absent", "windows"), None);
    }

    #[test]
    fn the_workspace_lock_pairs_wgpu_hal_and_gpu_allocator_on_one_windows_rs() {
        check_windows_rs_alignment(&root()).expect("windows-rs alignment");
    }
}
