//! The headless server as a `deb` and an RPM, with a systemd service, for the APT and DNF
//! repositories.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};

use crate::media::host_triple;
use crate::pack::fresh;
use crate::proc::{output, run, utf8};
use crate::rpm::{self, Spec};

const NAME: &str = "sdrmm";
const PRIVATE: &str = "usr/lib/sdrmm";
const PACKAGING: &str = "packaging/linux/sdrmm";
const SUMMARY: &str = "Modular software-defined radio, headless server";
const DESCRIPTION: &str = "Runs the SDRmm engine as a service, with the web UI built in.";
const MAINTAINER: &str = "SDRmm <contact@sdrmm.com>";
const DOCS: [&str; 3] = ["README.md", "LICENSE", "THIRD_PARTY_NOTICES.md"];
const DEB_SCRIPTS: [&str; 3] = ["postinst", "prerm", "postrm"];
const RPM_SCRIPTLETS: [&str; 3] = ["post", "preun", "postun"];

#[derive(Debug, PartialEq, Eq)]
struct Arch {
    deb: &'static str,
    rpm: &'static str,
}

fn arch(triple: &str) -> Result<Arch> {
    ensure!(triple.contains("linux"), "no server package for {triple}");
    match triple.split('-').next() {
        Some("x86_64") => Ok(Arch {
            deb: "amd64",
            rpm: "x86_64",
        }),
        Some("aarch64") => Ok(Arch {
            deb: "arm64",
            rpm: "aarch64",
        }),
        _ => bail!("no server package for {triple}"),
    }
}

/// Packages what `dist` staged for `target`, into `dist` beside its archive.
pub fn packages(root: &Path, target: Option<&str>) -> Result<()> {
    let triple = match target {
        Some(triple) => triple.to_owned(),
        None => host_triple()?,
    };
    let arch = arch(&triple)?;
    let version = env!("CARGO_PKG_VERSION");
    let out = root.join("dist");
    let staged = out.join(format!("{NAME}-{version}-{triple}"));
    ensure!(
        staged.join(NAME).is_file(),
        "{} holds no server: run `cargo xtask-release dist` first",
        staged.display()
    );
    let work = fresh(&out.join("server-package"))?;
    let tree = work.join("debian").join(NAME);
    lay_out(root, &staged, &tree)?;
    let deb = deb(root, &work, &tree, &arch, version, &out)?;
    rpm::from_deb(root, &rpm_spec(root)?, arch.rpm, &deb, &out)?;
    println!("server packages: {}", deb.display());
    Ok(())
}

/// The installed tree: the binary with the libraries `dist` bundled, the service, the user it
/// runs as, and the documents.
fn lay_out(root: &Path, staged: &Path, tree: &Path) -> Result<()> {
    install(&staged.join(NAME), &tree.join("usr/bin").join(NAME), 0o755)?;
    for library in libraries(staged)? {
        let name = library.file_name().context("library has no file name")?;
        install(&library, &tree.join(PRIVATE).join(name), 0o644)?;
    }
    let packaging = root.join(PACKAGING);
    install(
        &packaging.join("sdrmm.service"),
        &tree.join("usr/lib/systemd/system/sdrmm.service"),
        0o644,
    )?;
    install(
        &packaging.join("sysusers.conf"),
        &tree.join("usr/lib/sysusers.d/sdrmm.conf"),
        0o644,
    )?;
    for doc in DOCS {
        install(
            &staged.join(doc),
            &tree.join("usr/share/doc").join(NAME).join(doc),
            0o644,
        )?;
    }
    Ok(())
}

fn libraries(staged: &Path) -> Result<Vec<PathBuf>> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(staged)
        .with_context(|| format!("read {}", staged.display()))?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name().is_some_and(|name| {
                let name = name.to_string_lossy();
                name.starts_with("lib") && name.contains(".so.")
            })
        })
        .collect();
    found.sort();
    Ok(found)
}

fn install(from: &Path, to: &Path, mode: u32) -> Result<()> {
    let dir = to.parent().context("install target has no directory")?;
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    std::fs::copy(from, to).with_context(|| format!("copy {}", from.display()))?;
    set_mode(to, mode)
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
        .with_context(|| format!("chmod {}", path.display()))
}

#[cfg(not(unix))]
fn set_mode(_: &Path, _: u32) -> Result<()> {
    bail!("server packages are built on Linux")
}

fn deb(
    root: &Path,
    work: &Path,
    tree: &Path,
    arch: &Arch,
    version: &str,
    out: &Path,
) -> Result<PathBuf> {
    let kib = installed_kib(tree)?;
    let depends = depends(work, tree)?;
    let control = tree.join("DEBIAN");
    std::fs::create_dir_all(&control).with_context(|| format!("create {}", control.display()))?;
    std::fs::write(
        control.join("control"),
        control_text(version, arch.deb, &depends, kib),
    )?;
    for script in DEB_SCRIPTS {
        install(
            &root.join(PACKAGING).join("deb").join(script),
            &control.join(script),
            0o755,
        )?;
    }
    let deb = out.join(format!("{NAME}_{version}_{}.deb", arch.deb));
    run(
        "dpkg-deb",
        &[
            "--root-owner-group",
            "-Zxz",
            "--build",
            utf8(tree)?,
            utf8(&deb)?,
        ],
        root,
    )?;
    Ok(deb)
}

/// `dpkg-shlibdeps` names the packages of the system libraries the binaries link, at the
/// versions this build's libraries ask for. It finds the package being built through
/// `debian/control` and `debian/<name>` in `work`, which keeps the bundled libraries private.
fn depends(work: &Path, tree: &Path) -> Result<String> {
    std::fs::write(
        work.join("debian/control"),
        format!("Source: {NAME}\n\nPackage: {NAME}\nArchitecture: any\n"),
    )?;
    let relative = |path: &Path| -> Result<String> {
        let path = path
            .strip_prefix(work)
            .context("binary outside the build tree")?;
        Ok(utf8(path)?.to_owned())
    };
    let mut args = vec![
        "-O".to_owned(),
        "--ignore-missing-info".to_owned(),
        format!("-l{}", relative(&tree.join(PRIVATE))?),
        relative(&tree.join("usr/bin").join(NAME))?,
    ];
    for library in libraries(&tree.join(PRIVATE))? {
        args.push(relative(&library)?);
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    shlibs_depends(&output("dpkg-shlibdeps", &args, work)?)
}

fn shlibs_depends(printed: &str) -> Result<String> {
    printed
        .lines()
        .find_map(|line| line.strip_prefix("shlibs:Depends="))
        .map(str::to_owned)
        .context("dpkg-shlibdeps named no dependencies")
}

fn installed_kib(tree: &Path) -> Result<u64> {
    fn bytes(dir: &Path) -> Result<u64> {
        let mut total = 0;
        for entry in std::fs::read_dir(dir).with_context(|| format!("read {}", dir.display()))? {
            let entry = entry?;
            total += if entry.file_type()?.is_dir() {
                bytes(&entry.path())?
            } else {
                entry.metadata()?.len()
            };
        }
        Ok(total)
    }
    Ok(bytes(tree)?.div_ceil(1024))
}

fn control_text(version: &str, arch: &str, depends: &str, kib: u64) -> String {
    format!(
        "Package: {NAME}\n\
         Version: {}\n\
         Architecture: {arch}\n\
         Maintainer: {MAINTAINER}\n\
         Installed-Size: {kib}\n\
         Depends: {depends}\n\
         Recommends: libsoapysdr0.8\n\
         Section: hamradio\n\
         Priority: optional\n\
         Homepage: https://sdrmm.com\n\
         Description: {SUMMARY}\n {DESCRIPTION}\n",
        version.replace('-', "~"),
    )
}

fn rpm_spec(root: &Path) -> Result<Spec<'static>> {
    let mut scriptlets = String::new();
    for name in RPM_SCRIPTLETS {
        let path = root.join(PACKAGING).join("rpm").join(name);
        let body =
            std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
        scriptlets.push_str(&format!("\n%{name}\n{body}"));
    }
    Ok(Spec {
        name: NAME,
        summary: SUMMARY,
        description: DESCRIPTION,
        private: PRIVATE,
        scriptlets,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> PathBuf {
        crate::root().unwrap()
    }

    #[test]
    fn linux_triples_name_their_package_arches() {
        assert_eq!(
            arch("x86_64-unknown-linux-gnu").unwrap(),
            Arch {
                deb: "amd64",
                rpm: "x86_64"
            }
        );
        assert_eq!(
            arch("aarch64-unknown-linux-gnu").unwrap(),
            Arch {
                deb: "arm64",
                rpm: "aarch64"
            }
        );
        assert!(arch("aarch64-apple-darwin").is_err());
    }

    #[test]
    fn control_sorts_a_prerelease_before_its_release() {
        let control = control_text("1.6.0-rc.1", "arm64", "libc6 (>= 2.39)", 42);
        assert!(control.starts_with("Package: sdrmm\nVersion: 1.6.0~rc.1\n"));
        assert!(control.contains("\nArchitecture: arm64\n"));
        assert!(control.contains("\nInstalled-Size: 42\n"));
        assert!(control.contains("\nDepends: libc6 (>= 2.39)\n"));
        assert!(control.ends_with(&format!("Description: {SUMMARY}\n {DESCRIPTION}\n")));
    }

    #[test]
    fn depends_come_from_the_shlibs_line() {
        let printed =
            "dpkg-shlibdeps: warning: x\nshlibs:Depends=libc6 (>= 2.39), libgcc-s1 (>= 4.2)\n";
        assert_eq!(
            shlibs_depends(printed).unwrap(),
            "libc6 (>= 2.39), libgcc-s1 (>= 4.2)"
        );
        assert!(shlibs_depends("").is_err());
    }

    #[test]
    fn the_service_keeps_its_data_where_systemd_gives_it_a_directory() {
        let unit = std::fs::read_to_string(root().join(PACKAGING).join("sdrmm.service")).unwrap();
        let users = std::fs::read_to_string(root().join(PACKAGING).join("sysusers.conf")).unwrap();
        assert!(unit.contains("\nStateDirectory=sdrmm\nStateDirectoryMode=0700\nUMask=0077\n"));
        assert!(unit.contains("\nUser=sdrmm\n"));
        assert!(users.starts_with("u sdrmm - "));
        let exec = unit
            .lines()
            .find_map(|line| line.strip_prefix("ExecStart="))
            .unwrap();
        assert!(exec.starts_with("/usr/bin/sdrmm "));
        for flag in ["--db", "--recordings-dir", "--plugins-dir"] {
            let at = exec.find(flag).unwrap_or_else(|| panic!("{flag} missing"));
            assert!(
                exec[at + flag.len()..]
                    .trim_start()
                    .starts_with("/var/lib/sdrmm/")
            );
        }
    }

    #[test]
    fn rpm_scriptlets_carry_every_deb_script() {
        let spec = rpm_spec(&root()).unwrap();
        for name in RPM_SCRIPTLETS {
            assert!(spec.scriptlets.contains(&format!("\n%{name}\n")));
        }
        for script in DEB_SCRIPTS {
            assert!(root().join(PACKAGING).join("deb").join(script).is_file());
        }
    }

    #[cfg(unix)]
    #[test]
    fn lays_out_the_installed_tree() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let staged = dir.path().join("staged");
        std::fs::create_dir_all(&staged).unwrap();
        for file in [
            "sdrmm",
            "libavcodec.so.63",
            "libavcodec.so",
            "._libavcodec.so.63",
        ]
        .into_iter()
        .chain(DOCS)
        {
            std::fs::write(staged.join(file), b"x").unwrap();
        }
        let tree = dir.path().join("tree");
        lay_out(&root(), &staged, &tree).unwrap();
        let mode = |path: &str| {
            std::fs::metadata(tree.join(path))
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(mode("usr/bin/sdrmm"), 0o755);
        assert_eq!(mode("usr/lib/sdrmm/libavcodec.so.63"), 0o644);
        assert!(!tree.join("usr/lib/sdrmm/libavcodec.so").exists());
        assert!(!tree.join("usr/lib/sdrmm/._libavcodec.so.63").exists());
        assert_eq!(mode("usr/lib/systemd/system/sdrmm.service"), 0o644);
        assert_eq!(mode("usr/lib/sysusers.d/sdrmm.conf"), 0o644);
        assert_eq!(mode("usr/share/doc/sdrmm/LICENSE"), 0o644);
        assert_eq!(installed_kib(&tree).unwrap(), 1);
    }
}
