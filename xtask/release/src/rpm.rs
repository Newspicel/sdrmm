use std::path::Path;

use anyhow::{Context, Result, ensure};

use crate::pack::fresh;
use crate::proc::{run, utf8};

/// What an RPM says beyond the files it takes from its `deb`.
pub struct Spec<'a> {
    pub name: &'a str,
    pub summary: &'a str,
    pub description: &'a str,
    /// The shared libraries the package carries for itself, which it neither offers the system
    /// nor asks the system for.
    pub private: &'a str,
    /// `%post` and the other scriptlets, as the spec takes them.
    pub scriptlets: String,
}

/// Repackages `deb` as an RPM in `out`, so both carry the same files. `rpmbuild` derives the
/// system libraries it requires from the binaries.
pub fn from_deb(root: &Path, spec: &Spec, arch: &str, deb: &Path, out: &Path) -> Result<()> {
    let version = env!("CARGO_PKG_VERSION");
    let work = fresh(&out.join(format!("{}-rpm-build", spec.name)))?;
    let tree = fresh(&work.join("SOURCES/root"))?;
    run("dpkg-deb", &["-x", utf8(deb)?, utf8(&tree)?], root)?;
    let path = work.join(format!("{}.spec", spec.name));
    let text = spec_text(
        spec,
        version,
        &tree,
        &files(&tree)?,
        &private(&tree, spec.private)?,
    );
    std::fs::write(&path, text).with_context(|| format!("write {}", path.display()))?;
    let defines = [
        format!("_topdir {}", utf8(&work)?),
        format!("_rpmdir {}", utf8(out)?),
        "_build_name_fmt %%{NAME}-%%{VERSION}-%%{RELEASE}.%%{ARCH}.rpm".to_owned(),
    ];
    let mut args = vec!["-bb", "--target", arch];
    for define in &defines {
        args.extend(["--define", define]);
    }
    args.push(utf8(&path)?);
    run("rpmbuild", &args, root)
}

fn files(tree: &Path) -> Result<Vec<String>> {
    let mut files = Vec::new();
    walk(tree, tree, &mut files)?;
    files.sort();
    ensure!(!files.is_empty(), "{} holds no files", tree.display());
    Ok(files)
}

fn walk(tree: &Path, dir: &Path, files: &mut Vec<String>) -> Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            walk(tree, &path, files)?;
        } else if let Ok(relative) = path.strip_prefix(tree) {
            files.push(format!("/{}", relative.to_string_lossy()));
        }
    }
    Ok(())
}

fn private(tree: &Path, private: &str) -> Result<Vec<String>> {
    let dir = tree.join(private);
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .with_context(|| format!("read {}", dir.display()))?
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".so"))
        .collect();
    names.sort();
    Ok(names)
}

fn spec_text(
    spec: &Spec,
    version: &str,
    tree: &Path,
    files: &[String],
    private: &[String],
) -> String {
    let excluded = private
        .iter()
        .map(|name| regex_escape(name))
        .collect::<Vec<_>>()
        .join("|");
    let files = files
        .iter()
        .map(|file| format!("\"{file}\""))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "Name: {name}\n\
         Version: {version}\n\
         Release: 1\n\
         Summary: {summary}\n\
         License: AGPL-3.0-or-later\n\
         URL: https://sdrmm.com\n\
         %global __os_install_post %{{nil}}\n\
         %global _build_id_links none\n\
         %global __provides_exclude_from ^/{private_dir}/.*$\n\
         %global __requires_exclude ^({excluded})\n\n\
         %description\n\
         {description}\n\n\
         %install\n\
         cp -a \"{tree}/.\" \"%{{buildroot}}/\"\n\n\
         %files\n\
         {files}\n\
         {scriptlets}",
        name = spec.name,
        version = version.replace('-', "~"),
        summary = spec.summary,
        private_dir = spec.private,
        description = spec.description,
        tree = tree.display(),
        scriptlets = spec.scriptlets,
    )
}

fn regex_escape(name: &str) -> String {
    name.chars()
        .flat_map(|c| match c {
            '.' | '+' | '(' | ')' | '[' | ']' => vec!['\\', c],
            c => vec![c],
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(scriptlets: &str) -> Spec<'static> {
        Spec {
            name: "sdrmm-app",
            summary: "Modular software-defined radio",
            description: "Modular, client-server software-defined radio receiver.",
            private: "usr/lib/sdrmm-app",
            scriptlets: scriptlets.to_owned(),
        }
    }

    #[test]
    fn the_spec_keeps_bundled_libraries_out_of_the_dependency_graph() {
        let spec = spec_text(
            &spec(""),
            "1.2.3-rc.1",
            Path::new("/work/SOURCES/root"),
            &["/usr/bin/sdrmm-app".to_owned()],
            &["libcef.so".to_owned(), "libavcodec.so.62".to_owned()],
        );
        assert!(spec.contains("Version: 1.2.3~rc.1\n"));
        assert!(spec.contains("%global __provides_exclude_from ^/usr/lib/sdrmm-app/.*$\n"));
        assert!(spec.contains("%global __requires_exclude ^(libcef\\.so|libavcodec\\.so\\.62)\n"));
        assert!(spec.contains("cp -a \"/work/SOURCES/root/.\" \"%{buildroot}/\"\n"));
        assert!(spec.ends_with("%files\n\"/usr/bin/sdrmm-app\"\n"));
    }

    #[test]
    fn scriptlets_follow_the_files() {
        let spec = spec_text(
            &spec("%post\ntrue\n"),
            "1.2.3",
            Path::new("/root"),
            &["/usr/bin/sdrmm".to_owned()],
            &[],
        );
        assert!(
            spec.ends_with("%files\n\"/usr/bin/sdrmm\"\n%post\ntrue\n"),
            "{spec}"
        );
    }

    #[test]
    fn lists_every_file_of_the_tree() {
        let dir = tempfile::tempdir().unwrap();
        let private_dir = dir.path().join("usr/lib/sdrmm-app");
        std::fs::create_dir_all(private_dir.join("locales")).unwrap();
        std::fs::write(private_dir.join("locales/en-US.pak"), b"").unwrap();
        std::fs::write(private_dir.join("libcef.so"), b"").unwrap();
        assert_eq!(
            files(dir.path()).unwrap(),
            [
                "/usr/lib/sdrmm-app/libcef.so",
                "/usr/lib/sdrmm-app/locales/en-US.pak"
            ]
        );
        assert_eq!(
            private(dir.path(), "usr/lib/sdrmm-app").unwrap(),
            ["libcef.so"]
        );
    }
}
