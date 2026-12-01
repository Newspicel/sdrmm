use std::path::Path;

use anyhow::{Result, ensure};

/// The `xtask-gen` feature that builds the tract runtime `denoise-model` converts with.
pub(crate) const DENOISE_MODEL: &str = "denoise-model";
/// The `xtask-gen` feature that builds the `uniffi-bindgen` binaries the phone bindings come from.
pub(crate) const BINDGEN: &str = "bindgen";
/// Every `xtask-gen` part that `codegen` leaves out, which the lints and tests still cover.
pub(crate) const ALL_FEATURES: &str = "xtask-gen/denoise-model,xtask-gen/bindgen";

pub(crate) fn run(root: &Path, args: &[impl AsRef<str>]) -> Result<()> {
    let args: Vec<&str> = args.iter().map(AsRef::as_ref).collect();
    crate::run("cargo", &cargo_args(&args)?, root)
}

/// How cargo runs `xtask-gen`. Only `feature` builds a part `codegen` leaves out, so every
/// caller names the part it needs here or gets none.
pub(crate) fn cargo_run(feature: Option<&'static str>) -> Vec<&'static str> {
    let mut all = vec!["run", "--quiet", "-p", "xtask-gen"];
    if let Some(feature) = feature {
        all.extend(["--features", feature]);
    }
    all
}

/// A name `xtask-gen` does not know fails here, before cargo builds the decoders for it.
/// `compare decoders` times them, so it builds for release at once instead of rerunning itself.
fn cargo_args<'a>(args: &[&'a str]) -> Result<Vec<&'a str>> {
    let name = args.first().copied().unwrap_or_default();
    ensure!(
        xtask_release::GEN_COMMANDS.contains(&name),
        "unknown command `{name}`; generators: {}",
        xtask_release::GEN_COMMANDS.join(", ")
    );
    let mut all = cargo_run((name == DENOISE_MODEL).then_some(DENOISE_MODEL));
    if args.starts_with(&["compare", "decoders"]) {
        all.push("--release");
    }
    all.push("--");
    all.extend(args.iter().copied());
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mistyped_command_fails_before_cargo_runs() {
        let error = cargo_args(&["chek"]).unwrap_err().to_string();
        assert!(error.contains("chek"), "{error}");
        assert!(error.contains("fixtures"), "{error}");
    }

    #[test]
    fn a_generator_runs_in_xtask_gen_with_its_arguments() {
        assert_eq!(
            cargo_args(&["fixtures", "--out", "dir"]).unwrap(),
            [
                "run",
                "--quiet",
                "-p",
                "xtask-gen",
                "--",
                "fixtures",
                "--out",
                "dir"
            ]
        );
    }

    #[test]
    fn compare_decoders_builds_for_release_at_once() {
        assert_eq!(
            cargo_args(&["compare", "decoders", "--ours"]).unwrap(),
            [
                "run",
                "--quiet",
                "-p",
                "xtask-gen",
                "--release",
                "--",
                "compare",
                "decoders",
                "--ours",
            ]
        );
        assert!(
            !cargo_args(&["compare", "dsp"])
                .unwrap()
                .contains(&"--release")
        );
    }

    #[test]
    fn only_denoise_model_builds_tract() {
        assert_eq!(
            cargo_args(&[DENOISE_MODEL]).unwrap(),
            [
                "run",
                "--quiet",
                "-p",
                "xtask-gen",
                "--features",
                DENOISE_MODEL,
                "--",
                DENOISE_MODEL,
            ]
        );
        assert!(!cargo_args(&["codegen"]).unwrap().contains(&"--features"));
    }

    fn declared_features() -> Vec<String> {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("gen/Cargo.toml");
        let text = std::fs::read_to_string(manifest).unwrap();
        let mut features: Vec<String> = text
            .lines()
            .skip_while(|line| *line != "[features]")
            .skip(1)
            .take_while(|line| !line.starts_with('['))
            .filter_map(|line| line.split_once('='))
            .map(|(name, _)| format!("xtask-gen/{}", name.trim()))
            .collect();
        features.sort();
        features
    }

    #[test]
    fn the_lints_and_tests_build_every_gated_part() {
        let mut covered: Vec<&str> = ALL_FEATURES.split(',').collect();
        covered.sort_unstable();
        assert_eq!(declared_features(), covered);
        for feature in [DENOISE_MODEL, BINDGEN] {
            assert!(covered.contains(&format!("xtask-gen/{feature}").as_str()));
        }
    }
}
