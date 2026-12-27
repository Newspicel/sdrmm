use std::path::{Path, PathBuf};

use anyhow::{Result, bail, ensure};
use cef::{CefString, LogSeverity, Settings};
use tokio::runtime::Handle;
use url::Url;

use crate::{
    exit::{self, Exit},
    instance::Instance,
};

mod app;
mod client;
#[cfg(target_os = "macos")]
mod mac;
mod window;

/// What the browser process needs once Chromium is up.
#[derive(Clone, Debug)]
pub struct Start {
    pub url: Url,
    pub runtime: Handle,
}

/// Keeps the CEF library loaded; on macOS it is opened from the bundle at runtime.
pub struct Library {
    #[cfg(target_os = "macos")]
    _loader: cef::library_loader::LibraryLoader,
}

/// Loads CEF and claims the process for it. On macOS this also installs the application class
/// Chromium needs, which must happen before anything else touches `NSApp`.
pub fn load() -> Result<Library> {
    let exe = std::env::current_exe()?;
    #[cfg(target_os = "macos")]
    let library = {
        crate::paths::framework(&exe)?;
        let loader = cef::library_loader::LibraryLoader::new(&exe, false);
        ensure!(loader.load(), "could not load the Chromium framework");
        Library { _loader: loader }
    };
    #[cfg(not(target_os = "macos"))]
    let library = {
        crate::paths::runtime(&exe)?;
        Library {}
    };
    cef::api_hash(cef::sys::CEF_API_VERSION_LAST, 0);
    #[cfg(target_os = "macos")]
    mac::install()?;
    Ok(library)
}

/// Runs the window until it closes.
pub fn run(start: Start, cache: &Path, instance: &Instance) -> Result<()> {
    forget_session(&profile(cache))?;
    ensure!(
        initialize(cache, Some(start))?,
        "Chromium did not start: is SDRmm already running?"
    );
    instance.set_shown(true);
    cef::run_message_loop();
    instance.set_shown(false);
    cef::shutdown();
    Ok(())
}

/// Brings the window of the running app forward: a second Chromium on the same profile hands its
/// launch to the first and does not start.
pub fn raise_running(cache: &Path) -> Result<()> {
    if initialize(cache, None)? {
        cef::shutdown();
        bail!("SDRmm is closing");
    }
    let notified = cef::sys::cef_resultcode_t::CEF_RESULT_CODE_NORMAL_EXIT_PROCESS_NOTIFIED as i32;
    ensure!(
        cef::get_exit_code() == notified,
        "SDRmm is already running, but its window did not answer"
    );
    Ok(())
}

fn initialize(cache: &Path, start: Option<Start>) -> Result<bool> {
    let args = cef::args::Args::new();
    let settings = settings(cache)?;
    let mut app = app::ShellApp::new(start);
    let started = cef::initialize(
        Some(args.as_main_args()),
        Some(&settings),
        Some(&mut app),
        std::ptr::null_mut(),
    );
    Ok(started == 1)
}

/// Closes the window from any thread; the app exits once Chromium lets go of it.
pub fn quit(exit: Exit) {
    if exit == Exit::Relaunch {
        exit::relaunch_on_close();
    }
    window::close();
}

fn profile(cache: &Path) -> PathBuf {
    cache.join("browser")
}

fn settings(cache: &Path) -> Result<Settings> {
    let profile = profile(cache);
    std::fs::create_dir_all(&profile)?;
    let settings = Settings {
        no_sandbox: i32::from(!cfg!(target_os = "macos")),
        root_cache_path: path(&profile),
        cache_path: path(&profile),
        persist_session_cookies: 1,
        log_file: path(&cache.join("chromium.log")),
        log_severity: LogSeverity::WARNING,
        ..Default::default()
    };
    #[cfg(not(target_os = "macos"))]
    let settings = beside_runtime(settings)?;
    Ok(settings)
}

#[cfg(not(target_os = "macos"))]
fn beside_runtime(settings: Settings) -> Result<Settings> {
    let runtime = crate::paths::runtime(&std::env::current_exe()?)?;
    Ok(Settings {
        browser_subprocess_path: path(&runtime.helper),
        resources_dir_path: path(&runtime.resources),
        locales_dir_path: path(&runtime.locales),
        ..settings
    })
}

/// Chromium reopens the tabs of a run that did not exit cleanly. Their URLs carry that run's
/// server port, so each would be one more window that cannot reach the server.
fn forget_session(profile: &Path) -> Result<()> {
    match std::fs::remove_dir_all(profile.join("Default").join("Sessions")) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

fn path(path: &Path) -> CefString {
    CefString::from(path.to_string_lossy().as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_previous_session_is_never_restored() {
        let profile = tempfile::tempdir().unwrap();
        let sessions = profile.path().join("Default/Sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::write(sessions.join("Tabs_1"), b"tab").unwrap();
        forget_session(profile.path()).unwrap();
        assert!(!sessions.exists());
        assert!(profile.path().join("Default").exists());
    }

    #[test]
    fn a_fresh_profile_has_no_session_to_forget() {
        let profile = tempfile::tempdir().unwrap();
        forget_session(profile.path()).unwrap();
    }
}
