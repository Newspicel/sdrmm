use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
    sync::atomic::{AtomicBool, Ordering},
};

static RELAUNCH: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    Quit,
    Relaunch,
    Failed,
}

impl Exit {
    /// What the window asked for when it closed.
    pub fn requested() -> Self {
        if RELAUNCH.load(Ordering::Relaxed) {
            Self::Relaunch
        } else {
            Self::Quit
        }
    }

    pub fn finish(self) -> ExitCode {
        match self {
            Self::Quit => ExitCode::SUCCESS,
            Self::Failed => ExitCode::FAILURE,
            Self::Relaunch => relaunch(),
        }
    }
}

pub fn relaunch_on_close() {
    RELAUNCH.store(true, Ordering::Relaxed);
}

/// The `AppImage` file this app runs from. An update replaces that file, while the running
/// executable stays in the mount of the old one.
pub fn appimage() -> Option<PathBuf> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let own = std::env::current_exe().ok()?;
    let var = std::env::var_os;
    mounted_from(var("APPIMAGE"), var("APPDIR"), &own)
}

/// The `AppImage` that `own` is mounted from. Another app that is one hands its variables down to
/// everything it starts.
fn mounted_from(
    appimage: Option<OsString>,
    mount: Option<OsString>,
    own: &Path,
) -> Option<PathBuf> {
    let mount = mount.filter(|path| !path.is_empty())?;
    let file = appimage.filter(|path| !path.is_empty())?;
    own.starts_with(mount).then(|| file.into())
}

fn relaunch() -> ExitCode {
    let program = appimage().map_or_else(std::env::current_exe, Ok);
    let started = program.and_then(|program| Command::new(program).spawn());
    match started {
        Ok(_) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(%error, "could not start SDRmm again");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_appimage_it_is_mounted_from_starts_again() {
        let from = |file: &str, mount: &str, own: &str| {
            mounted_from(Some(file.into()), Some(mount.into()), Path::new(own))
        };
        let (file, mount) = ("/home/user/SDRmm.AppImage", "/tmp/.mount_SDRmm");
        assert_eq!(
            from(file, mount, "/tmp/.mount_SDRmm/usr/bin/sdrmm"),
            Some(PathBuf::from(file))
        );
        assert_eq!(from(file, mount, "/usr/bin/sdrmm"), None, "another app's");
        assert_eq!(from("", mount, "/tmp/.mount_SDRmm/usr/bin/sdrmm"), None);
        assert_eq!(from(file, "", "/usr/bin/sdrmm"), None);
        assert_eq!(mounted_from(None, None, Path::new("/usr/bin/sdrmm")), None);
    }
}
