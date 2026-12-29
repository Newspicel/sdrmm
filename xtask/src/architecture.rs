use std::{path::Path, process::Command};

use anyhow::{Context, Result, ensure};
use serde_json::Value;

pub(crate) const FORBIDDEN_ON_PHONES: &[&str] = &[
    "sdrmm-server",
    "sdrmm-engine",
    "sdrmm-channels",
    "sdrmm-decoder",
    "sdrmm-codec",
    "sdrmm-aviation",
    "sdrmm-array",
    "sdrmm-media",
    "sdrmm-dsp",
    "sdrmm-modem",
    "sdrmm-device",
    "sdrmm-usb-stream",
    "sdrmm-serial",
    "sdrmm-recorder",
    "sdrmm-audio-out",
    "sdrmm-voicechat",
    "codec2",
    "ffmpeg-the-third",
    "ffmpeg-sys-the-third",
    "opus",
    "nusb",
    "libloading",
    "rusqlite",
    "aws-lc-rs",
    "aws-lc-sys",
    "openssl",
    "openssl-sys",
    "wgpu",
];

pub(crate) fn check(root: &Path) -> Result<()> {
    let metadata = Command::new("cargo")
        .args(["metadata", "--format-version", "1", "--no-deps"])
        .current_dir(root)
        .output()
        .context("read workspace dependency metadata")?;
    ensure!(
        metadata.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&metadata.stderr)
    );
    validate(&serde_json::from_slice(&metadata.stdout)?)?;
    for features in production_feature_sets() {
        validate_production_tree(&production_tree(root, &features)?)?;
    }
    check_mobile_trees(root)
}

/// Every feature set a shipped sdrmm is built with: an optional dependency behind one of
/// them must not pull a test-support crate in either.
fn production_feature_sets() -> Vec<Vec<String>> {
    vec![
        vec!["--no-default-features".to_string()],
        Vec::new(),
        crate::release_features().to_vec(),
    ]
}

fn production_tree(root: &Path, features: &[String]) -> Result<String> {
    let tree = Command::new("cargo")
        .args(["tree", "-p", "sdrmm"])
        .args(features)
        .args(["-e", "normal", "--prefix", "none", "--format", "{p}|{f}"])
        .current_dir(root)
        .output()
        .context("inspect production dependencies")?;
    ensure!(
        tree.status.success(),
        "cargo tree {} failed: {}",
        features.join(" "),
        String::from_utf8_lossy(&tree.stderr)
    );
    Ok(String::from_utf8(tree.stdout)?)
}

fn check_mobile_trees(root: &Path) -> Result<()> {
    for target in crate::mobile::phone_targets() {
        validate_phone_tree(target, &crate::mobile::phone_tree(root, target)?)?;
    }
    Ok(())
}

fn validate_phone_tree(target: &str, tree: &str) -> Result<()> {
    let found: Vec<&str> = tree
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .filter(|name| FORBIDDEN_ON_PHONES.contains(name))
        .collect();
    ensure!(
        found.is_empty(),
        "sdrmm-mobile-core pulls {} into {target}",
        found.join(", ")
    );
    Ok(())
}

fn validate_production_tree(tree: &str) -> Result<()> {
    for name in [
        "sdrmm-test-support",
        "sdrmm-modem-test-support",
        "sdrmm-decoder-test-support",
    ] {
        ensure!(
            !tree
                .lines()
                .any(|line| line.split_whitespace().next() == Some(name)),
            "{name} leaked into the application dependency graph"
        );
    }
    Ok(())
}

const DEVICE_FORBIDDEN: &[&str] = &["sdrmm-channels", "sdrmm-engine", "sdrmm-server"];

fn is_device_crate(name: &str) -> bool {
    name.starts_with("sdrmm-device")
        || name.starts_with("sdrmm-iqlink")
        || ["sdrmm-usb-stream", "sdrmm-serial", "sdrmm-dvsi"].contains(&name)
}

fn validate_device_crates(packages: &[Value]) -> Result<()> {
    for package in packages {
        let Some(name) = package["name"].as_str() else {
            continue;
        };
        if !is_device_crate(name) {
            continue;
        }
        let Some(dependencies) = package["dependencies"].as_array() else {
            continue;
        };
        for dependency in dependencies {
            if !dependency["kind"].is_null() {
                continue;
            }
            let dependency_name = dependency["name"]
                .as_str()
                .context("dependency has no name")?;
            ensure!(
                !DEVICE_FORBIDDEN.contains(&dependency_name),
                "{name} must not depend on {dependency_name}"
            );
        }
    }
    Ok(())
}

fn validate(metadata: &Value) -> Result<()> {
    let packages = metadata["packages"]
        .as_array()
        .context("metadata has no packages")?;
    validate_device_crates(packages)?;
    for (name, allowed) in [
        ("sdrmm-dsp", &[][..]),
        ("sdrmm-modem", &["sdrmm-dsp"][..]),
        (
            "sdrmm-modem-test-support",
            &["sdrmm-dsp", "sdrmm-modem", "sdrmm-test-support"][..],
        ),
        ("sdrmm-crypto", &[][..]),
        ("sdrmm-voicechat", &[][..]),
        ("sdrmm-codec", &["sdrmm-dsp"][..]),
        ("sdrmm-aviation", &["sdrmm-dsp"][..]),
        ("sdrmm-orbit", &["sdrmm-dsp"][..]),
        (
            "sdrmm-media",
            &["sdrmm-modem", "sdrmm-codec", "sdrmm-decoder"][..],
        ),
        (
            "sdrmm-decoder",
            &["sdrmm-dsp", "sdrmm-modem", "sdrmm-codec", "sdrmm-wire"][..],
        ),
        (
            "sdrmm-channels",
            &[
                "sdrmm-dsp",
                "sdrmm-modem",
                "sdrmm-codec",
                "sdrmm-crypto",
                "sdrmm-aviation",
                "sdrmm-decoder",
                "sdrmm-media",
                "sdrmm-wire",
            ][..],
        ),
        (
            "sdrmm-array",
            &["sdrmm-dsp", "sdrmm-modem", "sdrmm-decoder", "sdrmm-wire"][..],
        ),
        ("sdrmm-mobile-core", &["sdrmm-wire"][..]),
        (
            "sdrmm-cps-web",
            &["sdrmm-cps", "sdrmm-serial", "sdrmm-wire"][..],
        ),
    ] {
        let package = packages
            .iter()
            .find(|package| package["name"] == name)
            .with_context(|| format!("missing {name}"))?;
        for dependency in package["dependencies"]
            .as_array()
            .context("package has no dependencies")?
        {
            if !dependency["kind"].is_null() {
                continue;
            }
            let dependency_name = dependency["name"]
                .as_str()
                .context("dependency has no name")?;
            ensure!(
                !dependency_name.starts_with("sdrmm-") || allowed.contains(&dependency_name),
                "{name} must not depend on {dependency_name}"
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn metadata(dependency: &Value) -> Value {
        json!({"packages": [
            {"name": "sdrmm-dsp", "dependencies": [dependency]},
            {"name": "sdrmm-modem", "dependencies": []},
            {"name": "sdrmm-channels", "dependencies": []},
            {"name": "sdrmm-modem-test-support", "dependencies": []},
            {"name": "sdrmm-mobile-core", "dependencies": []},
            {"name": "sdrmm-crypto", "dependencies": []},
            {"name": "sdrmm-codec", "dependencies": []},
            {"name": "sdrmm-decoder", "dependencies": []},
            {"name": "sdrmm-aviation", "dependencies": []},
            {"name": "sdrmm-media", "dependencies": []},
            {"name": "sdrmm-array", "dependencies": []},
            {"name": "sdrmm-voicechat", "dependencies": []},
            {"name": "sdrmm-orbit", "dependencies": []},
            {"name": "sdrmm-cps-web", "dependencies": []}
        ]})
    }

    #[test]
    fn mobile_core_may_only_depend_on_wire() {
        let mut data = metadata(&json!({"name": "num-complex", "kind": null}));
        data["packages"][4]["dependencies"] = json!([
            {"name": "sdrmm-wire", "kind": null},
            {"name": "sdrmm-server", "kind": "dev"},
            {"name": "tokio", "kind": null}
        ]);
        assert!(validate(&data).is_ok());
        data["packages"][4]["dependencies"] = json!([{"name": "sdrmm-engine", "kind": null}]);
        assert!(validate(&data).is_err());
    }

    #[test]
    fn forbidden_crates_are_listed() {
        for name in [
            "sdrmm-server",
            "sdrmm-channels",
            "codec2",
            "aws-lc-rs",
            "rusqlite",
            "nusb",
        ] {
            assert!(FORBIDDEN_ON_PHONES.contains(&name), "{name}");
        }
        let clean = "sdrmm-mobile-core v0.1.0 (/repo)\nsdrmm-wire v0.1.0 (/repo)\nring v0.17.14\n";
        assert!(validate_phone_tree("aarch64-apple-ios", clean).is_ok());
        let leaked = format!("{clean}sdrmm-server v0.1.0 (/repo)\naws-lc-rs v1.15.0\n");
        let error = validate_phone_tree("aarch64-linux-android", &leaked).expect_err("refused");
        assert_eq!(
            error.to_string(),
            "sdrmm-mobile-core pulls sdrmm-server, aws-lc-rs into aarch64-linux-android"
        );
    }

    #[test]
    fn core_cannot_depend_on_engine_but_test_dependencies_are_allowed() {
        assert!(validate(&metadata(&json!({"name": "sdrmm-engine", "kind": null}))).is_err());
        assert!(
            validate(&metadata(
                &json!({"name": "sdrmm-test-support", "kind": "dev"})
            ))
            .is_ok()
        );
    }

    #[test]
    fn application_cannot_include_either_test_support_crate() {
        for name in [
            "sdrmm-test-support",
            "sdrmm-modem-test-support",
            "sdrmm-decoder-test-support",
        ] {
            assert!(validate_production_tree(&format!("sdrmm v0.0.0|\n{name} v0.0.0|")).is_err());
            let mut data = metadata(&json!({"name": "num-complex", "kind": null}));
            data["packages"][1]["dependencies"] = json!([{"name": name, "kind": null}]);
            assert!(validate(&data).is_err());
        }
        assert!(validate_production_tree("sdrmm v0.0.0|\nsdrmm-modem v0.0.0|").is_ok());
    }

    #[test]
    fn codec_and_crypto_stay_beside_the_decoders() {
        let mut data = metadata(&json!({"name": "num-complex", "kind": null}));
        data["packages"][6]["dependencies"] = json!([{"name": "sdrmm-dsp", "kind": null}]);
        assert!(validate(&data).is_ok());
        data["packages"][6]["dependencies"] = json!([{"name": "sdrmm-decoder", "kind": null}]);
        assert!(validate(&data).is_err());
        data["packages"][6]["dependencies"] = json!([]);
        data["packages"][5]["dependencies"] = json!([{"name": "sdrmm-dsp", "kind": null}]);
        assert!(validate(&data).is_err());
    }

    #[test]
    fn aviation_and_media_stay_beneath_the_decoders() {
        let mut data = metadata(&json!({"name": "num-complex", "kind": null}));
        data["packages"][8]["dependencies"] = json!([{"name": "sdrmm-dsp", "kind": null}]);
        data["packages"][9]["dependencies"] = json!([{"name": "sdrmm-decoder", "kind": null}]);
        assert!(validate(&data).is_ok());
        data["packages"][8]["dependencies"] = json!([{"name": "sdrmm-wire", "kind": null}]);
        assert!(validate(&data).is_err());
        data["packages"][8]["dependencies"] = json!([]);
        data["packages"][9]["dependencies"] = json!([{"name": "sdrmm-channels", "kind": null}]);
        assert!(validate(&data).is_err());
    }

    #[test]
    fn array_processors_stay_off_the_engine_and_the_decoders() {
        let mut data = metadata(&json!({"name": "num-complex", "kind": null}));
        data["packages"][10]["dependencies"] = json!([
            {"name": "sdrmm-decoder", "kind": null},
            {"name": "sdrmm-wire", "kind": null}
        ]);
        assert!(validate(&data).is_ok());
        for name in ["sdrmm-engine", "sdrmm-channels"] {
            data["packages"][10]["dependencies"] = json!([{"name": name, "kind": null}]);
            assert!(validate(&data).is_err(), "{name}");
        }
    }

    #[test]
    fn a_device_backend_may_not_reach_for_the_decoders() {
        let packages = vec![json!({
            "name": "sdrmm-device-virtual",
            "dependencies": [{"name": "sdrmm-channels", "kind": null}]
        })];
        assert!(validate_device_crates(&packages).is_err());
        let packages = vec![json!({
            "name": "sdrmm-device-virtual",
            "dependencies": [
                {"name": "sdrmm-modem", "kind": null},
                {"name": "sdrmm-channels", "kind": "dev"}
            ]
        })];
        assert!(validate_device_crates(&packages).is_ok());
    }

    #[test]
    fn orbit_depends_on_dsp_only() {
        let mut data = metadata(&json!({"name": "num-complex", "kind": null}));
        data["packages"][12]["dependencies"] = json!([{"name": "sdrmm-dsp", "kind": null}]);
        assert!(validate(&data).is_ok());
        data["packages"][12]["dependencies"] = json!([{"name": "sdrmm-modem", "kind": null}]);
        assert!(validate(&data).is_err());
    }

    #[test]
    fn hardware_crates_without_the_device_prefix_are_held_to_the_device_rule() {
        for name in [
            "sdrmm-usb-stream",
            "sdrmm-serial",
            "sdrmm-iqlink",
            "sdrmm-iqlinkd",
            "sdrmm-dvsi",
        ] {
            let packages = vec![json!({
                "name": name,
                "dependencies": [{"name": "sdrmm-server", "kind": null}]
            })];
            assert!(validate_device_crates(&packages).is_err(), "{name}");
        }
        let packages = vec![json!({
            "name": "sdrmm-dvsi",
            "dependencies": [
                {"name": "sdrmm-codec", "kind": null},
                {"name": "sdrmm-serial", "kind": null}
            ]
        })];
        assert!(validate_device_crates(&packages).is_ok());
    }

    #[test]
    fn the_leak_check_covers_the_release_features() {
        let sets = production_feature_sets();
        assert!(sets.contains(&crate::release_features().to_vec()));
        assert!(sets.contains(&Vec::new()));
        assert!(sets.contains(&vec!["--no-default-features".to_string()]));
    }

    #[test]
    fn the_real_workspace_respects_the_boundaries() {
        check(&crate::root()).expect("crate boundaries and production features");
    }
}
