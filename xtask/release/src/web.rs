use std::path::Path;

use anyhow::{Result, ensure};

use crate::proc::run;

#[cfg(windows)]
pub const PNPM: &str = "pnpm.cmd";
#[cfg(not(windows))]
pub const PNPM: &str = "pnpm";

/// Installs every time: a no-op when `node_modules` matches the lockfile, and the only way to
/// pick up a lockfile a pull changed.
pub fn ensure_web_deps(root: &Path) -> Result<()> {
    for dir in ["web", "site", "codegen"] {
        run(
            PNPM,
            &[
                "--dir",
                dir,
                "install",
                "--frozen-lockfile",
                "--prefer-offline",
            ],
            root,
        )?;
    }
    Ok(())
}

pub fn web_build(root: &Path) -> Result<()> {
    ensure_web_deps(root)?;
    run(PNPM, &["--dir", "web", "build"], root)?;
    let index = root.join("web/dist/index.html");
    ensure!(
        index.exists(),
        "{} is missing after the web build: the artifact would embed an empty UI",
        index.display()
    );
    Ok(())
}
