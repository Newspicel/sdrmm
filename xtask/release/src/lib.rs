mod aur;
pub mod bundled;
pub mod changeset;
pub mod desktop;
mod discord;
pub mod dist;
mod ios;
pub mod linkage;
pub mod media;
pub mod pack;
pub mod proc;
mod rpm;
mod server_packages;
mod sums;
mod updater;
mod version;
pub mod web;

use std::path::{Path, PathBuf};

use anyhow::Result;
use clap::Subcommand;

/// The commands `xtask-gen` runs. `cargo xtask` forwards only these, so a mistyped name fails
/// before cargo builds the decoders, and its help lists them.
pub const GEN_COMMANDS: &[&str] = &[
    "codegen",
    "fixtures",
    "fuzz-seeds",
    "broadcast-fixtures",
    "excerpt",
    "replay",
    "net-capture",
    "ber",
    "denoise-model",
    "speech-model",
    "icons",
    "ident-matrix",
    "compare",
];

const HOMEPAGE: &str = "https://sdrmm.com";
const DOWNLOADS: &str = "https://downloads.sdrmm.com/releases";

#[derive(Subcommand)]
pub enum Cmd {
    /// Prints whether the iOS app changed since a release
    IosChanged {
        /// The release to compare with; without it the answer is true
        #[arg(long)]
        base: Option<String>,
    },
    /// Stamps a version into Cargo.toml, Cargo.lock and the Android build
    SetVersion { version: String },
    /// Adds a changeset to .changeset/
    Changeset {
        bump: changeset::Bump,
        summary: String,
    },
    /// Tags the next version from .changeset/
    Release {
        /// Prints the version and notes without tagging
        #[arg(long)]
        dry_run: bool,
    },
    /// Writes the notes of a tagged version
    ReleaseNotes {
        version: String,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Writes the Discord webhook payload for a release
    Discord {
        version: String,
        #[arg(long)]
        notes: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Writes the desktop updater manifest for built artifacts
    UpdaterManifest {
        #[arg(long)]
        version: String,
        /// Where the artifacts are
        #[arg(long)]
        dir: PathBuf,
        #[arg(long)]
        base_url: String,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Writes the AUR packages for a release
    Aur {
        #[arg(long)]
        version: String,
        /// The release's sha256 sums file
        #[arg(long)]
        sums: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Builds and stages the release archive
    Dist {
        #[arg(long)]
        target: Option<String>,
    },
    /// Packs the source archive with the built UI
    SourceDist,
    /// Packages the staged server as deb and RPM
    ServerPackages {
        #[arg(long)]
        target: Option<String>,
    },
    /// Checks that every library a bundle links resolves inside it
    LinkCheck {
        path: PathBuf,
        /// A library name fragment allowed to come from outside the bundle
        #[arg(long = "external")]
        external: Vec<String>,
    },
}

pub fn run(root: &Path, cmd: &Cmd) -> Result<()> {
    match cmd {
        Cmd::IosChanged { base } => ios::changed(root, base.as_deref()),
        Cmd::SetVersion { version } => version::set(root, version),
        Cmd::Changeset { bump, summary } => changeset::add(root, *bump, summary),
        Cmd::Release { dry_run } => changeset::release(root, *dry_run),
        Cmd::ReleaseNotes { version, out } => changeset::notes(root, version, out.as_deref()),
        Cmd::Discord {
            version,
            notes,
            out,
        } => discord::payload(version, notes, out),
        Cmd::UpdaterManifest {
            version,
            dir,
            base_url,
            out,
        } => updater::manifest(dir, version, base_url, out.as_deref()),
        Cmd::Aur { version, sums, out } => aur::packages(sums, version, out),
        Cmd::Dist { target } => dist::dist(root, target.as_deref()),
        Cmd::SourceDist => dist::source_dist(root),
        Cmd::ServerPackages { target } => server_packages::packages(root, target.as_deref()),
        Cmd::LinkCheck { path, external } => linkage::check(path, external),
    }
}

/// Found at run time: a path baked in at compile time goes stale when worktrees share a
/// target directory, and then writes land in the wrong checkout.
pub fn root() -> Result<PathBuf> {
    let start = match std::env::var_os("CARGO_MANIFEST_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => std::env::current_dir()?,
    };
    start
        .ancestors()
        .find(|dir| is_workspace_root(dir))
        .map(Path::to_path_buf)
        .ok_or_else(|| anyhow::anyhow!("no workspace root above {}", start.display()))
}

fn is_workspace_root(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join("Cargo.toml"))
        .is_ok_and(|manifest| manifest.lines().any(|line| line.trim() == "[workspace]"))
}
