//! Buildkite calls this from the checkout root. Only pipeline YAML goes to stdout.
use anyhow::Result;
use rust_buildkite::pipeline;
use std::io::{self, Write};

fn main() -> Result<()> {
    io::stdout().lock().write_all(generate()?.as_bytes())?;
    Ok(())
}

fn generate() -> Result<String> {
    let pipeline = pipeline! {
        agents: { queue: "linux-medium" },
        allowed_commands: ["buildkite-agent", "cargo", "docker", "bash", "tar"],
        secrets: { DOCKER_LOGIN_PASSWORD: "PACKAGES_TOKEN" },
        env: {
            BUILDKITE_GIT_LFS_ENABLED: "false",
            GIT_LFS_SKIP_SMUDGE: "1",
            CARGO_HOME: "/cache/bkcache/cargo-home",
            CARGO_TARGET_DIR: "/cache/bkcache/target",
            CARGO_INCREMENTAL: "0",
            CARGO_TERM_COLOR: "always",
            RUST_BACKTRACE: "1",
            RUSTFLAGS: "-C link-arg=-fuse-ld=lld"
        },
        default_plugins: [
            {
                "docker-login#v3.1.0": {
                    server: "packages.buildkite.com/zachgray/freehands-ci",
                    username: "buildkite",
                    "password-env": "DOCKER_LOGIN_PASSWORD"
                }
            },
            {
                "docker#v5.14.0": {
                    image: "packages.buildkite.com/zachgray/freehands-ci/toolchain:1.100.1-r1",
                    chown: true,
                    "mount-buildkite-agent": false,
                    // Peer workers isolate their umask with unshare(CLONE_FS).
                    "security-opts": ["seccomp=tools/ci/seccomp.json"],
                    "shm-size": "1g",
                    environment: ["CARGO_HOME", "CARGO_TARGET_DIR", "CARGO_INCREMENTAL",
                                  "CARGO_TERM_COLOR", "RUST_BACKTRACE", "RUSTFLAGS"],
                    volumes: ["/cache/bkcache:/cache/bkcache"]
                }
            }
        ],
        presets: {
            linux: {
                cache: { name: "freehands-linux", paths: ["target"], size: "100g" },
                timeout_in_minutes: 90
            }
        },
        steps: [
            // This job needs the host builder, not the image it's about to publish.
            command {
                key: "publish",
                label: ":whale: Publish toolchain image",
                no_default_plugins: true,
                timeout_in_minutes: 60,
                commands: [
                    cmd!("buildkite-agent secret get PACKAGES_TOKEN | docker login packages.buildkite.com/zachgray/freehands-ci --username buildkite --password-stdin"),
                    cmd!("docker manifest inspect packages.buildkite.com/zachgray/freehands-ci/toolchain:1.100.1-r1 >/dev/null 2>&1 || docker buildx build --tag packages.buildkite.com/zachgray/freehands-ci/toolchain:1.100.1-r1 --push tools/ci"),
                    cmd!("docker logout packages.buildkite.com/zachgray/freehands-ci")
                ]
            },
            command {
                key: "lint",
                label: ":mag: Format and Clippy",
                preset: "linux",
                depends_on: ["publish"],
                if_changed: { include: "**", exclude: ["**.md", "docs/**"] },
                commands: [
                    cmd!("cargo fmt --all --check"),
                    cmd!("cargo fmt --manifest-path gui/Cargo.toml --check"),
                    cmd!("cargo fmt --manifest-path tools/ci/Cargo.toml --check"),
                    cmd!("cargo clippy --locked --all-targets -- -D warnings"),
                    cmd!("cargo clippy --locked --no-default-features --all-targets -- -D warnings"),
                    cmd!("cargo clippy --locked --manifest-path gui/Cargo.toml --all-targets -- -D warnings"),
                    cmd!("cargo clippy --locked --manifest-path tools/ci/Cargo.toml --all-targets -- -D warnings")
                ]
            },
            // Hosted agents commit a volume only when the job exits successfully.
            // Save both sets of test binaries before running any tests.
            command {
                key: "build-tests",
                label: ":rust: Build Linux tests",
                preset: "linux",
                depends_on: ["lint"],
                if_changed: { include: "**", exclude: ["**.md", "docs/**"] },
                r#if: r#"build.branch != "main" && env('BUILDKITE_TAG') == ''"#,
                commands: [cmd!("bash tools/ci/test.sh build")]
            },
            command {
                key: "test",
                label: ":test_tube: Linux terminal, GUI and peer stress",
                preset: "linux",
                depends_on: ["build-tests"],
                if_changed: { include: "**", exclude: ["**.md", "docs/**"] },
                r#if: r#"build.branch != "main" && env('BUILDKITE_TAG') == ''"#,
                commands: [cmd!("bash tools/ci/test.sh run")]
            },
            // Main may be its own diff base. Never use if_changed on artifacts.
            command {
                key: "package-linux",
                label: ":package: Linux x86_64",
                depends_on: ["publish"],
                preset: "linux",
                r#if: r#"build.branch == "main" || env('BUILDKITE_TAG') != '' || build.message =~ /\[postmerge\]/i"#,
                commands: [
                    cmd!("cargo build --locked --release --bin freehands"),
                    cmd!("tar -czf freehands-linux-x86_64.tar.gz -C /cache/bkcache/target/x86_64-unknown-linux-gnu/release freehands")
                ],
                artifact_paths: ["freehands-linux-x86_64.tar.gz"]
            }
        ]
    };
    Ok(serde_yaml::to_string(&pipeline)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_yaml::Value;

    fn step<'a>(pipeline: &'a Value, key: &str) -> Result<&'a Value> {
        pipeline["steps"]
            .as_sequence()
            .into_iter()
            .flatten()
            .find(|s| s["key"] == key)
            .ok_or_else(|| anyhow::anyhow!("missing step: {key}"))
    }

    #[test]
    fn bootstrap_and_native_cargo_layout_agree() -> Result<()> {
        let mirror: Value =
            serde_yaml::from_str(include_str!("../../../../.buildkite/pipeline.yml"))?;
        let bootstrap = &mirror["steps"][0];
        let yaml: Value = serde_yaml::from_str(&generate()?)?;
        for key in ["CARGO_HOME", "CARGO_TARGET_DIR"] {
            assert_eq!(bootstrap["env"][key], yaml["env"][key]);
        }
        assert!(
            include_str!("../../../../.cargo/config.toml").contains(r#"target = "host-tuple""#)
        );
        let entry = format!(
            "{}/x86_64-unknown-linux-gnu/debug/gen_ci_pipeline",
            yaml["env"]["CARGO_TARGET_DIR"].as_str().unwrap_or_default()
        );
        assert!(
            bootstrap["command"]
                .as_str()
                .is_some_and(|s| s.contains(&entry))
        );
        Ok(())
    }

    #[test]
    fn only_the_publisher_uses_the_host_builder() -> Result<()> {
        let yaml: Value = serde_yaml::from_str(&generate()?)?;
        let publish = step(&yaml, "publish")?;
        assert!(publish["plugins"].is_null());
        let build = publish["commands"][1].as_str().unwrap_or_default();
        let dockerfile = include_str!("../../Dockerfile");
        let toolchain = include_str!("../../../../rust-toolchain.toml");
        let rust = toolchain.split('"').nth(1).unwrap_or_default();
        assert!(dockerfile.contains(&format!("FROM rust:{rust}-bookworm")));
        for key in ["lint", "build-tests", "test", "package-linux"] {
            let job = step(&yaml, key)?;
            let plugins = &job["plugins"];
            assert_eq!(
                plugins[0]["docker-login#v3.1.0"]["password-env"],
                "DOCKER_LOGIN_PASSWORD"
            );
            let docker = &plugins[1]["docker#v5.14.0"];
            let image = docker["image"].as_str().unwrap_or_default();
            assert!(image.contains(&format!("toolchain:{rust}-")));
            assert!(build.contains(&format!("manifest inspect {image} ")));
            assert!(build.contains(&format!("--tag {image} ")));
            assert_eq!(docker["mount-buildkite-agent"], false);
            assert_eq!(docker["volumes"][0], "/cache/bkcache:/cache/bkcache");
            assert_eq!(job["cache"]["name"], "freehands-linux");
        }
        Ok(())
    }

    #[test]
    fn checks_share_change_filters_but_artifacts_do_not() -> Result<()> {
        let yaml: Value = serde_yaml::from_str(&generate()?)?;
        let lint = step(&yaml, "lint")?;
        let build = step(&yaml, "build-tests")?;
        let test = step(&yaml, "test")?;
        let package = step(&yaml, "package-linux")?;
        assert_eq!(lint["depends_on"][0], "publish");
        assert_eq!(build["depends_on"][0], "lint");
        assert_eq!(test["depends_on"][0], "build-tests");
        assert_eq!(build["if_changed"], test["if_changed"]);
        assert_eq!(build["if"], test["if"]);
        assert_eq!(build["command"], "bash tools/ci/test.sh build");
        assert_eq!(test["command"], "bash tools/ci/test.sh run");
        assert_eq!(lint["if_changed"], test["if_changed"]);
        assert_eq!(lint["if_changed"]["exclude"][0], "**.md");
        assert_eq!(
            test["if"],
            r#"build.branch != "main" && env('BUILDKITE_TAG') == ''"#
        );
        assert_eq!(package["depends_on"][0], "publish");
        assert!(package["if_changed"].is_null());
        assert_eq!(
            package["if"],
            r#"build.branch == "main" || env('BUILDKITE_TAG') != '' || build.message =~ /\[postmerge\]/i"#
        );
        assert_eq!(
            package["artifact_paths"][0],
            "freehands-linux-x86_64.tar.gz"
        );
        Ok(())
    }
}
