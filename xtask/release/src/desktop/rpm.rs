use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use super::Platform;
use crate::rpm::{Spec, from_deb as rpm_from_deb};

const NAME: &str = "sdrmm-app";

/// Repackages the `deb` that `cargo packager` built as an RPM.
pub fn from_deb(root: &Path, platform: &Platform, packages: &Path) -> Result<()> {
    let deb = find_deb(packages, env!("CARGO_PKG_VERSION"))?;
    let spec = Spec {
        name: NAME,
        summary: "Modular software-defined radio",
        description: "Modular, client-server software-defined radio receiver.",
        private: "usr/lib/sdrmm-app",
        scriptlets: String::new(),
    };
    rpm_from_deb(root, &spec, platform.arch, &deb, packages)
}

fn find_deb(packages: &Path, version: &str) -> Result<PathBuf> {
    let prefix = format!("{NAME}_{version}_");
    std::fs::read_dir(packages)
        .with_context(|| format!("read {}", packages.display()))?
        .flatten()
        .map(|entry| entry.path())
        .find(|path| {
            path.extension().is_some_and(|ext| ext == "deb")
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(&prefix))
        })
        .with_context(|| {
            format!(
                "no {prefix}*.deb in {}: build `deb` with `rpm`",
                packages.display()
            )
        })
}
