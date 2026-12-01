use std::path::Path;

use anyhow::{Context, Result, bail, ensure};

pub fn set(root: &Path, version: &str) -> Result<()> {
    let version = version.strip_prefix('v').unwrap_or(version);
    validate(version)?;
    let manifest = root.join("Cargo.toml");
    let lock = root.join("Cargo.lock");
    let properties = root.join(ANDROID_PROPERTIES);
    let manifest_text = read(&manifest)?;
    let lock_text = read(&lock)?;
    let members = members(&lock_text, &workspace_version(&manifest_text)?);
    let stamped = [
        (&manifest, stamp_manifest(&manifest_text, version)?),
        (&lock, stamp_lock(&lock_text, &members, version)),
        (&properties, stamp_properties(&read(&properties)?, version)?),
    ];
    for (path, text) in &stamped {
        write(path, text)?;
    }
    println!("version: {version}");
    Ok(())
}

const ANDROID_PROPERTIES: &str = "apps/android/gradle.properties";
const ANDROID_VERSION_NAME: &str = "sdrmmVersionName=";

fn stamp_properties(properties: &str, version: &str) -> Result<String> {
    let mut hits = 0;
    let mut out = String::with_capacity(properties.len());
    for line in properties.lines() {
        if line.starts_with(ANDROID_VERSION_NAME) {
            out.push_str(&format!("{ANDROID_VERSION_NAME}{version}\n"));
            hits += 1;
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    ensure!(
        hits == 1,
        "expected exactly one `{ANDROID_VERSION_NAME}` in {ANDROID_PROPERTIES}, found {hits}"
    );
    Ok(out)
}

fn validate(version: &str) -> Result<()> {
    let parts: Vec<&str> = version.split('.').collect();
    let numeric: Vec<u64> = parts.iter().filter_map(|p| p.parse().ok()).collect();
    ensure!(
        parts.len() == 3 && numeric.len() == 3,
        "`{version}` is not a plain major.minor.patch version, e.g. 0.2.0. \
         Suffixes are not usable: the Windows MSI bundler cannot express one."
    );
    for (value, limit, field) in [
        (numeric[0], 255, "major"),
        (numeric[1], 255, "minor"),
        (numeric[2], 65_535, "patch"),
    ] {
        ensure!(
            value <= limit,
            "`{version}` has a {field} of {value}: the Windows MSI bundler caps it at {limit}"
        );
    }
    Ok(())
}

fn read(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))
}

fn write(path: &Path, text: &str) -> Result<()> {
    std::fs::write(path, text).with_context(|| format!("write {}", path.display()))
}

fn stamp_manifest(manifest: &str, version: &str) -> Result<String> {
    let mut section = "";
    let mut hits = 0;
    let mut out = String::with_capacity(manifest.len());
    for line in manifest.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            section = trimmed;
        }
        if section == "[workspace.package]" && trimmed.starts_with("version") {
            out.push_str(&format!("version = \"{version}\"\n"));
            hits += 1;
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    ensure!(
        hits == 1,
        "expected exactly one `version` under [workspace.package] in Cargo.toml, found {hits}"
    );
    Ok(out)
}

fn workspace_version(manifest: &str) -> Result<String> {
    let mut section = "";
    for line in manifest.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            section = trimmed;
        }
        if section == "[workspace.package]"
            && trimmed.starts_with("version")
            && let Some(value) = trimmed.split('"').nth(1)
        {
            return Ok(value.to_owned());
        }
    }
    bail!("Cargo.toml has no `version` under [workspace.package]")
}

/// Local packages at the workspace version. A path crate with a version of its own, such as a
/// `[patch]` stand-in, keeps it: stamping it would leave the lock out of date.
fn members(lock: &str, workspace: &str) -> Vec<String> {
    let version = format!("version = \"{workspace}\"");
    lock.split("[[package]]")
        .skip(1)
        .filter(|block| !block.contains("\nsource = "))
        .filter(|block| block.lines().any(|line| line == version))
        .filter_map(|block| block.lines().find_map(|line| line.strip_prefix("name = ")))
        .map(str::to_owned)
        .collect()
}

fn stamp_lock(lock: &str, members: &[String], version: &str) -> String {
    let mut out = String::with_capacity(lock.len());
    let mut local = false;
    for line in lock.lines() {
        if let Some(name) = line.strip_prefix("name = ") {
            local = members.iter().any(|member| member == name);
        }
        if local && line.starts_with("version = ") {
            out.push_str(&format!("version = \"{version}\"\n"));
            local = false;
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCK: &str = "version = 4\n\n[[package]]\nname = \"anyhow\"\nversion = \"1.0.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n\n[[package]]\nname = \"libopus_sys\"\nversion = \"0.3.3\"\n\n[[package]]\nname = \"sdrmm\"\nversion = \"0.9.0\"\ndependencies = [\n \"anyhow\",\n]\n";

    #[test]
    fn stamps_only_workspace_versioned_local_packages_in_the_lock() {
        let stamped = stamp_lock(LOCK, &members(LOCK, "0.9.0"), "2.0.0");
        assert_eq!(stamped, LOCK.replace("0.9.0", "2.0.0"));
    }

    #[test]
    fn reads_the_workspace_version() {
        let manifest =
            "[package]\nversion = \"1.0.0\"\n\n[workspace.package]\nversion = \"0.9.0\"\n";
        assert_eq!(workspace_version(manifest).unwrap(), "0.9.0");
    }

    #[test]
    fn stamps_the_workspace_package_version() {
        let manifest =
            "[package]\nversion = \"1.0.0\"\n\n[workspace.package]\nversion = \"0.9.0\"\n";
        let stamped = stamp_manifest(manifest, "2.0.0").unwrap();
        assert_eq!(stamped, manifest.replace("0.9.0", "2.0.0"));
    }

    #[test]
    fn stamps_the_android_version_name() {
        let properties = "sdrmm.abis=arm64-v8a\nsdrmmVersionName=0.0.0\nsdrmmVersionCode=1\n";
        let stamped = stamp_properties(properties, "2.0.0").unwrap();
        assert_eq!(stamped, properties.replace("0.0.0", "2.0.0"));
    }

    #[test]
    fn rejects_android_properties_without_a_version_name() {
        let error = stamp_properties("sdrmm.abis=arm64-v8a\n", "2.0.0")
            .unwrap_err()
            .to_string();
        assert!(error.contains("found 0"), "{error}");
    }

    #[test]
    fn a_bad_properties_file_leaves_every_file_untouched() {
        let root = tempfile::tempdir().expect("tempdir");
        let manifest = "[workspace.package]\nversion = \"0.9.0\"\n";
        let files = [
            ("Cargo.toml", manifest),
            ("Cargo.lock", LOCK),
            (ANDROID_PROPERTIES, "sdrmm.abis=arm64-v8a\n"),
        ];
        for (rel, text) in files {
            let path = root.path().join(rel);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("create");
            std::fs::write(path, text).expect("write");
        }
        assert!(set(root.path(), "2.0.0").is_err());
        for (rel, text) in files {
            assert_eq!(read(&root.path().join(rel)).expect("read"), text, "{rel}");
        }
    }

    #[test]
    fn rejects_suffixes_and_msi_overflow() {
        assert!(validate("2.0.0").is_ok());
        assert!(validate("2.0.0-rc.1").is_err());
        assert!(validate("256.0.0").is_err());
    }
}
