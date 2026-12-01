//! Pinned downloads for the model converters.

use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};

/// Fetches `url` to `to` unless a copy with the pinned digest is already there. The bytes land
/// in a `.part` file and take the final name only once their digest matches, so an interrupted
/// fetch never passes for a finished one.
pub(crate) fn pinned(url: &str, sha256: &str, to: &Path) -> Result<()> {
    if to.exists() && digest(to)? == sha256 {
        return Ok(());
    }
    let part = part(to);
    println!("fetching {url}");
    let status = Command::new("curl")
        .args(["-fsSL", "--retry", "3", "-o"])
        .arg(&part)
        .arg(url)
        .status()
        .context("curl not found")?;
    ensure!(status.success(), "curl failed for {url}");
    let fetched = digest(&part)?;
    if fetched != sha256 {
        fs::remove_file(&part).with_context(|| format!("remove {}", part.display()))?;
        bail!("{url} has sha256 {fetched}, pinned {sha256}");
    }
    fs::rename(&part, to).with_context(|| format!("rename {} to {}", part.display(), to.display()))
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn digest(path: &Path) -> Result<String> {
    let bytes = fs::read(path).with_context(|| format!("read {}", path.display()))?;
    Ok(hex(&Sha256::digest(bytes)))
}

fn part(to: &Path) -> PathBuf {
    let mut name = OsString::from(to.as_os_str());
    name.push(".part");
    PathBuf::from(name)
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;

    fn source(dir: &Path) -> (String, String) {
        let path = dir.join("source.bin");
        fs::write(&path, b"weights").expect("write source");
        (
            format!("file://{}", path.display()),
            hex(&Sha256::digest(b"weights")),
        )
    }

    #[test]
    fn a_partial_copy_is_fetched_again() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (url, sha256) = source(dir.path());
        let to = dir.path().join("model.bin");
        fs::write(&to, b"wei").expect("write partial");
        pinned(&url, &sha256, &to).expect("fetched");
        assert_eq!(fs::read(&to).expect("read"), b"weights");
        assert!(!part(&to).exists());
    }

    #[test]
    fn a_mismatched_fetch_leaves_nothing_behind() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (url, _) = source(dir.path());
        let to = dir.path().join("model.bin");
        let error = pinned(&url, "00", &to)
            .expect_err("digest differs")
            .to_string();
        assert!(error.contains("pinned 00"), "{error}");
        assert!(!to.exists() && !part(&to).exists());
    }
}
