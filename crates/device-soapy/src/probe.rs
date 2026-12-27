use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, channel},
    },
    time::{Duration, Instant},
};

use sdrmm_device::DeviceError;
use sdrmm_wire::DeviceInfo;
use serde::{Deserialize, Serialize};

const PROBE_FLAG: &str = "--sdrmm-probe-soapy";
const CHILD_MARKER: &str = "SDRMM_SOAPY_PROBE_CHILD";
const MODE: &str = "SDRMM_SOAPY_PROBE";
const IN_PROCESS: &str = "in-process";
const TIMEOUT: Duration = Duration::from_secs(20);
const REPLY_WAIT: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(10);
const STDERR_TAIL: usize = 400;
const FARM_PREFIX: &str = "sdrmm-soapy-";
const ROOT_ENV: &str = "SOAPY_SDR_ROOT";
const PLUGIN_PATH_ENV: &str = "SOAPY_SDR_PLUGIN_PATH";

/// Drivers whose device search reaches onto the network.
const NETWORK_DRIVERS: [&str; 2] = ["remote", "uhd"];

static LOCAL_MODULES: OnceLock<Option<PathBuf>> = OnceLock::new();
static ALL_MODULES: OnceLock<Option<PathBuf>> = OnceLock::new();

fn module_driver(module: &Path) -> Option<String> {
    let name = module.file_name()?.to_str()?.to_ascii_lowercase();
    let name = name.strip_prefix("lib").unwrap_or(&name);
    let stem = name.split_once("support")?.0;
    (!stem.is_empty()).then(|| stem.to_owned())
}

fn link_allowed(modules: &[PathBuf], hidden: &[String], dir: &Path) -> std::io::Result<bool> {
    let allowed: Vec<&PathBuf> = modules
        .iter()
        .filter(|module| !module_driver(module).is_some_and(|driver| hidden.contains(&driver)))
        .collect();
    if allowed.len() == modules.len() {
        return Ok(false);
    }
    create_private(dir)?;
    for module in allowed {
        let Some(name) = module.file_name() else {
            continue;
        };
        link(module, &dir.join(name))?;
    }
    Ok(true)
}

fn create_private(dir: &Path) -> std::io::Result<()> {
    private_builder().create(dir)
}

#[cfg(unix)]
fn private_builder() -> std::fs::DirBuilder {
    use std::os::unix::fs::DirBuilderExt;

    let mut builder = std::fs::DirBuilder::new();
    builder.mode(0o700);
    builder
}

#[cfg(not(unix))]
fn private_builder() -> std::fs::DirBuilder {
    std::fs::DirBuilder::new()
}

fn farm_path() -> std::io::Result<PathBuf> {
    let drawn = getrandom::u64().map_err(std::io::Error::other)?;
    Ok(std::env::temp_dir().join(format!("{FARM_PREFIX}{drawn:016x}")))
}

#[cfg(unix)]
fn link(module: &Path, at: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(module, at)
}

#[cfg(not(unix))]
fn link(module: &Path, at: &Path) -> std::io::Result<()> {
    std::fs::copy(module, at).map(|_| ())
}

/// The module folder a search of `scope` loads from, or nothing when it may load all of them.
pub(crate) fn allowed_modules(hidden: &[String], scope: Scope) -> Option<&'static Path> {
    let folder = match scope {
        Scope::Fast => &LOCAL_MODULES,
        Scope::Deep => &ALL_MODULES,
    };
    folder
        .get_or_init(|| {
            let hidden = scope.hides(hidden);
            let modules: Vec<PathBuf> = crate::soapy::list_modules()
                .into_iter()
                .map(PathBuf::from)
                .collect();
            let farm = farm_path().and_then(|dir| {
                link_allowed(&modules, &hidden, &dir).map(|linked| linked.then_some(dir))
            });
            match farm {
                Ok(dir) => dir,
                Err(error) => {
                    tracing::warn!(%error, ?scope, "soapy probe: no SoapySDR module could be hidden");
                    None
                }
            }
        })
        .as_deref()
}

static HELPER: AtomicBool = AtomicBool::new(false);

/// Answers a probe request and exits when this process was spawned as one, and otherwise marks
/// the running executable as a probe helper so later enumerations run in a child process.
///
/// Call it before parsing arguments: vendor `SoapySDR` modules open USB devices while enumerating
/// and a faulty one aborts or segfaults the process it runs in.
pub fn enable_isolated_probes() {
    HELPER.store(true, Ordering::Relaxed);
    let mut args = std::env::args_os().skip(1);
    if args.next().is_none_or(|flag| flag != PROBE_FLAG) {
        return;
    }
    let filter = args
        .next()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    std::process::exit(run_child(&filter));
}

/// How far a search may reach.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Scope {
    /// Only what is attached to this machine: milliseconds, and safe to run on a hotplug tick.
    Fast,
    /// Network discovery as well, which vendor modules answer in seconds.
    Deep,
}

impl Scope {
    /// `hidden` and what else a search of this scope leaves out.
    fn hides(self, hidden: &[String]) -> Vec<String> {
        let network: &[&str] = match self {
            Self::Fast => &NETWORK_DRIVERS,
            Self::Deep => &[],
        };
        let network = network.iter().map(|driver| (*driver).to_owned());
        hidden.iter().cloned().chain(network).collect()
    }
}

fn run_child(filter: &str) -> i32 {
    let found = match crate::enumerate_serialized(filter) {
        Ok(found) => found,
        Err(error) => {
            eprintln!("soapy enumerate: {error}");
            return 1;
        }
    };
    let reply: Vec<Found> = found.iter().map(Found::new).collect();
    match serde_json::to_string(&reply) {
        Ok(json) => {
            println!("{json}");
            0
        }
        Err(error) => {
            eprintln!("soapy probe encode: {error}");
            1
        }
    }
}

fn isolated() -> bool {
    HELPER.load(Ordering::Relaxed)
        && std::env::var_os(CHILD_MARKER).is_none()
        && !std::env::var(MODE).is_ok_and(|mode| mode == IN_PROCESS)
}

/// A device as the search found it: what the rest of the engine sees, and the arguments that
/// reopen exactly this radio without searching again.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Found {
    pub(crate) info: DeviceInfo,
    pub(crate) args: String,
}

impl Found {
    fn new(args: &crate::soapy::Args) -> Self {
        Self {
            info: crate::device_info(args),
            args: args.to_string(),
        }
    }

    pub(crate) fn is_driver(&self, driver: &str) -> bool {
        crate::soapy::Args::from(self.args.as_str())
            .get("driver")
            .is_some_and(|found| found.eq_ignore_ascii_case(driver))
    }
}

/// Searches for devices matching `filter`, out of process where the running executable supports it.
///
/// A process that enumerates in-process cannot choose which modules are loaded: the first search
/// loads them all, so there `modules` has nothing left to decide.
pub(crate) fn devices(filter: &str, modules: Option<&Path>) -> Result<Vec<Found>, DeviceError> {
    if isolated() {
        return spawn(filter, modules);
    }
    Ok(crate::enumerate_serialized(filter)
        .map_err(|error| DeviceError::Io(format!("soapy enumerate: {error}")))?
        .iter()
        .map(Found::new)
        .collect())
}

fn spawn(filter: &str, modules: Option<&Path>) -> Result<Vec<Found>, DeviceError> {
    let exe = std::env::current_exe().map_err(|error| {
        DeviceError::Io(format!(
            "soapy probe: cannot locate this executable: {error}"
        ))
    })?;
    run(&exe, filter, modules, TIMEOUT)
}

fn run(
    exe: &std::path::Path,
    filter: &str,
    modules: Option<&Path>,
    timeout: Duration,
) -> Result<Vec<Found>, DeviceError> {
    let mut command = Command::new(exe);
    command.arg(PROBE_FLAG).arg(filter).env(CHILD_MARKER, "1");
    if let Some(dir) = modules {
        command
            .env(ROOT_ENV, dir.join("root"))
            .env(PLUGIN_PATH_ENV, dir);
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| DeviceError::Io(format!("soapy probe: cannot spawn helper: {error}")))?;

    let stdout = child.stdout.take().map(drain);
    let stderr = child.stderr.take().map(drain);
    let Some(status) = wait(&mut child, timeout)? else {
        return Err(DeviceError::Io(format!(
            "soapy probe helper timed out after {timeout:?} and was killed"
        )));
    };
    let waited = timeout.min(REPLY_WAIT);
    let stderr = stderr
        .and_then(|pipe| pipe.text(waited))
        .unwrap_or_default();

    if !status.success() {
        return Err(DeviceError::Io(format!(
            "soapy probe helper failed ({status}): {}",
            tail(&stderr)
        )));
    }
    let Some(stdout) = stdout.and_then(|pipe| pipe.text(waited)) else {
        return Err(DeviceError::Io(format!(
            "soapy probe: the helper exited but its reply was still held after {waited:?}"
        )));
    };
    serde_json::from_str(stdout.trim())
        .map_err(|error| DeviceError::Io(format!("soapy probe: unreadable reply: {error}")))
}

fn wait(
    child: &mut std::process::Child,
    timeout: Duration,
) -> Result<Option<std::process::ExitStatus>, DeviceError> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(Some(status)),
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Ok(None);
            }
            Ok(None) => std::thread::sleep(POLL),
            Err(error) => {
                return Err(DeviceError::Io(format!("soapy probe: {error}")));
            }
        }
    }
}

struct Drained(Receiver<String>);

impl Drained {
    fn text(self, within: Duration) -> Option<String> {
        self.0.recv_timeout(within).ok()
    }
}

fn drain(mut pipe: impl Read + Send + 'static) -> Drained {
    let (collected, waiting) = channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let read = pipe.read_to_string(&mut text);
        if let Err(error) = read {
            text.push_str(&format!("\nsoapy probe: reading the helper pipe: {error}"));
        }
        drop(collected.send(text));
    });
    Drained(waiting)
}

fn tail(stderr: &str) -> String {
    let trimmed = stderr.trim();
    match trimmed.char_indices().nth_back(STDERR_TAIL - 1) {
        Some((at, _)) if at > 0 => format!("…{}", &trimmed[at..]),
        _ => trimmed.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use sdrmm_wire::DeviceBackend;

    use super::*;

    #[test]
    fn a_module_is_named_for_the_driver_it_carries() {
        let driver = |name: &str| module_driver(Path::new(name));
        assert_eq!(
            driver("/opt/lib/librtlsdrSupport.so").as_deref(),
            Some("rtlsdr")
        );
        assert_eq!(driver("libHackRFSupport.dylib").as_deref(), Some("hackrf"));
        assert_eq!(driver("libairspyhfSupport.so").as_deref(), Some("airspyhf"));
        assert_eq!(driver("PlutoSDRSupport.dll").as_deref(), Some("plutosdr"));
        assert_eq!(driver("libsomething.so"), None);
    }

    #[test]
    fn natively_handled_modules_are_left_out_of_the_probe() {
        let installed = installed(&[
            "librtlsdrSupport.so",
            "libairspySupport.so",
            "libuhdSupport.so",
        ]);
        let hidden = ["rtlsdr".to_owned(), "airspyhf".to_owned()];
        assert_eq!(
            loaded(&installed, &hidden),
            ["libairspySupport.so", "libuhdSupport.so"]
        );
    }

    fn installed(names: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        for name in names {
            std::fs::write(dir.path().join(name), b"").expect("module");
        }
        dir
    }

    fn files_in(dir: &Path) -> Vec<PathBuf> {
        let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
            .expect("dir")
            .map(|entry| entry.expect("entry").path())
            .collect();
        found.sort();
        found
    }

    fn loaded(installed: &tempfile::TempDir, hidden: &[String]) -> Vec<String> {
        let probe = tempfile::tempdir().expect("tempdir");
        let dir = probe.path().join("modules");
        assert!(link_allowed(&files_in(installed.path()), hidden, &dir).expect("link"));
        files_in(&dir)
            .iter()
            .filter_map(|module| Some(module.file_name()?.to_string_lossy().into_owned()))
            .collect()
    }

    #[test]
    fn a_module_farm_is_private_and_never_reuses_a_path() {
        let installed = tempfile::tempdir().expect("tempdir");
        let modules: Vec<PathBuf> = ["librtlsdrSupport.so", "libuhdSupport.so"]
            .iter()
            .map(|name| {
                let path = installed.path().join(name);
                std::fs::write(&path, b"").expect("module");
                path
            })
            .collect();
        let hidden = vec!["rtlsdr".to_owned()];
        let farm = farm_path().expect("path");
        assert_ne!(farm, farm_path().expect("path"), "the name is drawn fresh");
        assert!(farm.starts_with(std::env::temp_dir()));
        assert!(link_allowed(&modules, &hidden, &farm).expect("farm"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&farm).expect("farm").permissions().mode();
            assert_eq!(mode & 0o777, 0o700, "the farm is this process's own");
        }
        assert!(
            link_allowed(&modules, &hidden, &farm).is_err(),
            "a farm somebody got in first is refused"
        );
        std::fs::remove_dir_all(&farm).expect("clean up");
    }

    #[cfg(unix)]
    #[test]
    fn a_grandchild_holding_the_pipes_does_not_wedge_the_probe() {
        let (dir, path) = helper("sleep 30 &\necho $! > \"$0.pid\"\necho '[]'");
        let _grandchild = Reaped(dir.path().join("helper.pid"));
        let start = Instant::now();
        let error = run(&path, "", None, Duration::from_millis(200))
            .expect_err("the reply never arrives whole");
        assert!(error.to_string().contains("still held"), "{error}");
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "the join was bounded"
        );
    }

    #[test]
    fn nothing_to_hide_leaves_the_search_paths_alone() {
        let dir = tempfile::tempdir().expect("tempdir");
        let modules = vec![PathBuf::from("/opt/lib/libuhdSupport.so")];
        assert!(
            !link_allowed(&modules, &["rtlsdr".to_owned()], &dir.path().join("m")).expect("link")
        );
    }

    #[test]
    fn a_library_without_a_helper_enumerates_in_process() {
        assert!(
            !isolated(),
            "a process that never called enable_isolated_probes has no helper to spawn"
        );
    }

    #[test]
    fn a_fast_search_loads_no_module_that_reaches_the_network() {
        let installed = installed(&[
            "libairspySupport.so",
            "libremoteSupport.so",
            "librtlsdrSupport.so",
            "libuhdSupport.so",
        ]);
        let native = ["rtlsdr".to_owned()];
        assert_eq!(
            loaded(&installed, &Scope::Fast.hides(&native)),
            ["libairspySupport.so"]
        );
        assert_eq!(
            loaded(&installed, &Scope::Deep.hides(&native)),
            [
                "libairspySupport.so",
                "libremoteSupport.so",
                "libuhdSupport.so"
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_helper_is_told_what_to_search_for() {
        let (_dir, path) = helper("echo \"$1 $2\" >&2\nexit 1");
        let error = run(&path, "driver=remote", None, Duration::from_secs(5))
            .expect_err("this helper answers with its arguments and fails");
        let message = error.to_string();
        let asked = format!("{PROBE_FLAG} driver=remote");
        assert!(message.contains(&asked), "{message}");
    }

    #[test]
    fn short_helper_errors_are_reported_whole() {
        assert_eq!(tail("  rtlsdr open failed\n"), "rtlsdr open failed");
    }

    #[test]
    fn long_helper_errors_keep_their_end() {
        let noise = "x".repeat(STDERR_TAIL * 2);
        let reported = tail(&format!("{noise}boom"));
        assert!(reported.starts_with('…'), "{reported}");
        assert!(reported.ends_with("boom"), "{reported}");
        assert_eq!(reported.chars().count(), STDERR_TAIL + 1);
    }

    /// Kills the process whose id a helper wrote here, so it does not outlive its test holding
    /// every descriptor the test process had open.
    #[cfg(unix)]
    struct Reaped(PathBuf);

    #[cfg(unix)]
    impl Drop for Reaped {
        fn drop(&mut self) {
            if let Ok(pid) = std::fs::read_to_string(&self.0) {
                let _ = Command::new("kill").arg(pid.trim()).status();
            }
        }
    }

    #[cfg(unix)]
    fn helper(body: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("helper");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write helper");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        (dir, path)
    }

    #[cfg(unix)]
    #[test]
    fn a_helper_reply_carries_the_device_and_the_arguments_that_reopen_it() {
        let reply = serde_json::to_string(&vec![Found {
            info: DeviceInfo {
                driver: DeviceBackend::SOAPY,
                key: "00000001".to_string(),
                label: "NESDR SMArt v5".to_string(),
                serial: Some("00000001".to_string()),
                profile: None,
            },
            args: "driver=rtlsdr, serial=00000001".to_string(),
        }])
        .expect("encode");
        let (_dir, path) = helper(&format!("echo '{reply}'"));
        let found = run(&path, "", None, Duration::from_secs(5)).expect("probe");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].info.key, "00000001");
        assert_eq!(found[0].args, "driver=rtlsdr, serial=00000001");
    }

    #[test]
    fn probe_arguments_survive_the_trip_back_into_soapy() {
        let original = crate::soapy::Args::from("driver=rtlsdr, serial=00000001, label=NESDR");
        let reopened = crate::soapy::Args::from(original.to_string().as_str());
        for key in ["driver", "serial", "label"] {
            assert_eq!(
                reopened.get(key),
                original.get(key),
                "`{key}` must survive the child reply"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_helper_killed_by_a_vendor_driver_reports_instead_of_taking_us_with_it() {
        let (_dir, path) = helper("echo 'rtlsdr open failed' >&2\nkill -SEGV $$");
        let error = run(&path, "", None, Duration::from_secs(5)).expect_err("probe must fail");
        let message = error.to_string();
        assert!(message.contains("probe helper failed"), "{message}");
        assert!(message.contains("rtlsdr open failed"), "{message}");
    }

    #[cfg(unix)]
    #[test]
    fn a_wedged_helper_is_killed_and_reported() {
        let (_dir, path) = helper("exec sleep 30");
        let start = Instant::now();
        let error = run(&path, "", None, Duration::from_millis(200)).expect_err("probe must fail");
        assert!(error.to_string().contains("timed out"), "{error}");
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "kill took too long"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_helper_that_answers_with_noise_is_an_error_not_a_panic() {
        let (_dir, path) = helper("echo not-json");
        let error = run(&path, "", None, Duration::from_secs(5)).expect_err("probe must fail");
        assert!(error.to_string().contains("unreadable reply"), "{error}");
    }

    #[test]
    fn a_reply_round_trips_through_the_child_encoding() {
        let found = vec![Found {
            info: DeviceInfo {
                driver: DeviceBackend::SOAPY,
                key: "00000001".to_string(),
                label: "Generic RTL2832U".to_string(),
                serial: Some("00000001".to_string()),
                profile: None,
            },
            args: "driver=rtlsdr, serial=00000001".to_string(),
        }];
        let json = serde_json::to_string(&found).expect("encode");
        let decoded: Vec<Found> = serde_json::from_str(&json).expect("decode");
        assert_eq!(decoded, found);
    }
}
