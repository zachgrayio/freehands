//! Buildkite calls this from the checkout root. Only pipeline YAML goes to stdout.
use anyhow::{Context, Result};
use rust_buildkite::pipeline;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{self, Write};

fn main() -> Result<()> {
    io::stdout().lock().write_all(generate()?.as_bytes())?;
    Ok(())
}

// Buildkite compares the entire PR to its base. Do not schedule a producer
// again if the exact inputs listed in its if_changed filter are already pinned.
const MAC_INPUTS: &str = "f6bcc3d45ad250f1e03bf733f72a4b3b22da9e29275fe82b125194faba1bb8a9";
const WINDOWS_INPUTS: &str = "e30206f155b12c9eef456001aa6344b41ba44c99e890a9c6c5d39e724df33813";

fn fingerprint(job: &serde_yaml::Value) -> Result<String> {
    // Embed only the exact producer inputs, so Cargo and Bazel runfiles agree.
    macro_rules! input {
        ($path:expr, $($name:literal),+) => {
            match $path {
                $($name => include_str!(concat!("../../../../", $name)),)+
                other => anyhow::bail!("undeclared toolchain input {other}"),
            }
        };
    }
    let paths: Vec<String> = serde_yaml::from_value(job["if_changed"].clone())?;
    let mut hash = Sha256::new();
    for path in paths {
        let input = input!(
            path.as_str(),
            "rust-toolchain.toml",
            "code_modes/ocaml/toolchain/bootstrap.sh",
            "code_modes/ocaml/toolchain/freehands.opam",
            "code_modes/ocaml/toolchain/freehands.opam.locked",
            "code_modes/ocaml/toolchain/windows.patch",
            "tools/ci/native-toolchain.sh",
            "tools/ci/native-windows.ps1"
        );
        hash.update(input.replace("\r\n", "\n"));
        hash.update([0]);
    }
    Ok(hex::encode(hash.finalize()))
}

fn generate() -> Result<String> {
    generate_with(MAC_INPUTS, WINDOWS_INPUTS)
}

// Buildkite interpolates $ during upload. $$ preserves the regex end anchor.
const RELEASE_IF: &str =
    r#"build.tag != null && build.tag =~ /^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$$/"#;

fn generate_with(mac_inputs: &str, windows_inputs: &str) -> Result<String> {
    let pipeline = pipeline! {
        agents: { queue: "linux-medium" },
        // The host agent's BEP directory isn't mounted in the build container.
        set_build_event_binary_file_path: false,
        set_execution_log_compact_file_path: false,
        allowed_commands: ["bazel", "buildkite-agent", "docker", "bash", "cp", "chmod", "tar", "powershell.exe"],
        env: {
            BUILDKITE_GIT_LFS_ENABLED: "false",
            GIT_LFS_SKIP_SMUDGE: "1",
            RUST_BACKTRACE: "1"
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
                    image: "packages.buildkite.com/zachgray/freehands-ci/toolchain:1.100.1-r3",
                    chown: true,
                    "mount-buildkite-agent": false,
                    // Peer workers isolate their umask with unshare(CLONE_FS).
                    "security-opts": ["seccomp=tools/ci/seccomp.json"],
                    "shm-size": "1g",
                    environment: ["CRITERION_HOME", "RUST_BACKTRACE"],
                    volumes: ["/tmp/freehands-bazel-cache:/cache/bkcache"]
                }
            }
        ],
        presets: {
            linux: {
                cache: { name: "freehands-linux", paths: ["/tmp/freehands-bazel-cache"], size: "100g" },
                timeout_in_minutes: 90
            }
        },
        steps: [
            // Standalone native toolchain producers. Do not inherit Linux Docker,
            // registry credentials, linker flags or cache paths.
            command {
                key: "toolchain-macos",
                label: ":apple: macOS arm64 toolchain",
                agents: { queue: "macos-medium" },
                no_default_plugins: true,
                timeout_in_minutes: 90,
                if_changed: ["rust-toolchain.toml", "code_modes/ocaml/toolchain/bootstrap.sh",
                             "code_modes/ocaml/toolchain/freehands.opam", "code_modes/ocaml/toolchain/freehands.opam.locked",
                             "code_modes/ocaml/toolchain/windows.patch", "tools/ci/native-toolchain.sh"],
                commands: [cmd!("bash tools/ci/native-toolchain.sh")],
                env: { TOOLCHAIN_PACKAGE: "freehands-toolchain-macos-arm64" }
            },
            command {
                key: "toolchain-windows",
                label: ":windows: Windows x64 MSVC toolchain",
                agents: { queue: "windows-medium" },
                no_default_plugins: true,
                timeout_in_minutes: 120,
                if_changed: ["rust-toolchain.toml", "code_modes/ocaml/toolchain/bootstrap.sh",
                             "code_modes/ocaml/toolchain/freehands.opam", "code_modes/ocaml/toolchain/freehands.opam.locked",
                             "code_modes/ocaml/toolchain/windows.patch", "tools/ci/native-toolchain.sh",
                             "tools/ci/native-windows.ps1"],
                commands: [cmd!("powershell.exe -NoProfile -NonInteractive -File tools/ci/native-windows.ps1")],
                env: { TOOLCHAIN_PACKAGE: "freehands-toolchain-windows-x64-msvc" }
            },
            // This job needs the host builder, not the image it's about to publish.
            command {
                key: "publish",
                label: ":whale: Publish toolchain image",
                no_default_plugins: true,
                timeout_in_minutes: 60,
                commands: [
                    cmd!("buildkite-agent secret get PACKAGES_TOKEN | docker login packages.buildkite.com/zachgray/freehands-ci --username buildkite --password-stdin"),
                    cmd!("docker manifest inspect packages.buildkite.com/zachgray/freehands-ci/toolchain:1.100.1-r3 >/dev/null 2>&1 || docker buildx build --tag packages.buildkite.com/zachgray/freehands-ci/toolchain:1.100.1-r3 --push tools/ci"),
                    cmd!("docker logout packages.buildkite.com/zachgray/freehands-ci")
                ]
            },
            command {
                key: "bazel-linux",
                label: ":bazel: Linux checks",
                preset: "linux",
                depends_on: ["publish"],
                commands: [
                    bazel_test { target_patterns: runtime!("//:host_tests //tools/ci:pipeline_test //gui:gui_test //code_modes/... //xtask:package_test //:terminal //code_modes/cpp:prelude //tools/worker_bench:protocol //tools/worker_bench:helpers"), config: "ci_checks" },
                    bazel_run { target_patterns: runtime!("//xtask:standard"), config: "ci_linux", args: ["package", "--check"] },
                    cmd!("bash tools/ci/test.sh")
                ]
            },
            command {
                key: "bench-modes",
                label: ":stopwatch: Code mode benchmarks",
                preset: "linux",
                depends_on: ["bazel-linux"],
                r#if: r#"build.message =~ /\[bench-modes\]/i"#,
                env: { CRITERION_HOME: "/cache/bkcache/criterion" },
                commands: [
                    bazel_build { target_patterns: runtime!("//:freehands_cpp_dist"), config: "ci_linux", compilation_mode: "opt" },
                    bazel_run { target_patterns: runtime!("//tools/worker_bench:protocol"), config: "ci_linux", compilation_mode: "opt", args: ["--bench"] },
                    bazel_run { target_patterns: runtime!("//tools/worker_bench:helpers"), config: "ci_linux", compilation_mode: "opt", args: ["--bench"] }
                ]
            },
            // Main may be its own diff base. Never use if_changed on artifacts.
            command {
                key: "package-linux",
                label: ":package: Linux x86_64",
                depends_on: ["bazel-linux"],
                preset: "linux",
                r#if: r#"build.branch == "main" || env('BUILDKITE_TAG') != '' || build.message =~ /\[postmerge\]/i"#,
                commands: [bazel_run { target_patterns: runtime!("//xtask:standard"), config: "ci_linux", compilation_mode: "opt", args: ["package"] }],
                artifact_paths: ["freehands-linux-x86_64.tar.gz"]
            },
            command {
                key: "build-cpp-linux",
                label: ":bazel: Build Linux Clang provider and seed LLVM cache",
                cache: { name: "freehands-linux-llvm", paths: ["/tmp/freehands-bazel-cache"], size: "100g" },
                timeout_in_minutes: 120,
                depends_on: ["publish"],
                r#if: r#"build.message =~ /\[(cpp|all-platforms|warm-llvm)\]/i"#,
                commands: [
                    bazel_build { target_patterns: runtime!("//code_modes/cpp:freehands_cpp"), config: "ci_linux" },
                    cmd!("cp bazel-bin/code_modes/cpp/freehands_cpp freehands_cpp")
                ],
                artifact_paths: ["freehands_cpp"]
            },
            command {
                key: "cpp-linux",
                label: ":bazel: Clang interpreter",
                preset: "linux",
                depends_on: ["bazel-linux", "build-cpp-linux"],
                r#if: r#"build.message =~ /\[(cpp|all-platforms)\]/i"#,
                commands: [
                    cmd!("chmod +x freehands_cpp"),
                    bazel_test { target_patterns: runtime!("//code_modes/cpp:smoke"), config: "ci_linux_prebuilt" },
                    bazel_run { target_patterns: runtime!("//:freehands_cpp_dist"), config: "ci_linux_prebuilt", args: ["code_mode", "check", "cpp"] }
                ]
            },
            // The container's bazel-bin symlink doesn't resolve on the agent.
            // Export only the final executable, not the cache or runfiles tree.
            command {
                key: "cpp-windows",
                label: ":bazel: Windows C++ provider (Linux cross-build)",
                // Parallel Linux jobs publish independent volume snapshots.
                // Never overwrite the previous Windows graph with a Linux one.
                cache: { name: "freehands-windows-cross", paths: ["/tmp/freehands-bazel-cache"], size: "100g" },
                timeout_in_minutes: 120,
                depends_on: ["publish"],
                r#if: r#"build.message =~ /\[(windows-cpp|all-platforms)\]/i"#,
                commands: [
                    bazel_build { target_patterns: runtime!("//code_modes/cpp:freehands_cpp"), config: "ci_windows_cross" },
                    cmd!("cp bazel-bin/code_modes/cpp/freehands_cpp.exe freehands_cpp.exe")
                ],
                artifact_paths: ["freehands_cpp.exe"]
            },
            // Independent gates, not a global wait. Skipped gates on tags or
            // explicit commit markers satisfy the corresponding dependency.
            block {
                key: "run-macos",
                block: ":apple: Run macOS checks",
                depends_on: [],
                blocked_state: "passed",
                r#if: r#"env('BUILDKITE_TAG') == '' && build.message !~ /\[(macos|all-platforms)\]/i"#
            },
            command {
                key: "check-macos",
                label: ":apple: macOS arm64 build and tests",
                agents: { queue: "macos-medium" },
                no_default_plugins: true,
                depends_on: ["run-macos"],
                cache: { name: "freehands-macos", paths: ["/Users/Shared/freehands-cache"], size: "50g" },
                timeout_in_minutes: 90,
                env: {
                    BAZELISK_HOME: "/Users/Shared/freehands-cache/bazelisk",
                    TOOLCHAIN_PACKAGE: "freehands-toolchain-macos-arm64",
                    TOOLCHAIN_COMMIT: "d6d656c2ec1801f782bc36951f997dd20953ddea",
                    TOOLCHAIN_SHA256: "b5a9f9a2beed0c22ce4214275f9739f1be34f60736248d52c134d83d18e44519"
                },
                commands: [cmd!("bash tools/ci/native-check.sh")]
            },
            block {
                key: "run-windows",
                block: ":windows: Run Windows checks",
                depends_on: [],
                blocked_state: "passed",
                r#if: r#"env('BUILDKITE_TAG') == '' && build.message !~ /\[(windows|windows-cpp|all-platforms)\]/i"#
            },
            command {
                key: "check-windows",
                label: ":windows: Windows x64 MSVC build and tests",
                agents: { queue: "windows-medium" },
                no_default_plugins: true,
                depends_on: ["run-windows", "cpp-windows"],
                timeout_in_minutes: 120,
                env: {
                    TOOLCHAIN_PACKAGE: "freehands-toolchain-windows-x64-msvc",
                    TOOLCHAIN_COMMIT: "d6d656c2ec1801f782bc36951f997dd20953ddea",
                    TOOLCHAIN_SHA256: "7e3625c19fed92314f79e51786e19ac456805103f30768c27d6b616a61daae4f"
                },
                commands: [cmd!("powershell.exe -NoProfile -NonInteractive -File tools/ci/native-windows.ps1 -Check")]
            },
            command {
                key: "github-release",
                label: ":github: Draft GitHub release",
                no_default_plugins: true,
                r#if: runtime!(RELEASE_IF),
                depends_on: ["package-linux", "check-macos", "check-windows"],
                timeout_in_minutes: 15,
                commands: [cmd!("bash tools/ci/github-release.sh")]
            }
        ]
    };
    // The pinned DSL only supports pipeline-wide secrets. Scope registry
    // access to jobs using the Docker login plugin, not the native hosts.
    let mut yaml = serde_yaml::to_value(pipeline)?;
    let steps = yaml["steps"].as_sequence_mut().expect("pipeline steps");
    for (key, pin) in [
        ("toolchain-macos", mac_inputs),
        ("toolchain-windows", windows_inputs),
    ] {
        let job = steps
            .iter()
            .find(|job| job["key"] == key)
            .context("missing producer")?;
        let current = fingerprint(job)?;
        if current == pin {
            steps.retain(|step| step["key"] != key);
        } else {
            eprintln!("{key} candidate inputs: {current}");
        }
    }
    for step in steps {
        if !step["plugins"][0]["docker-login#v3.1.0"].is_null() {
            step["secrets"]["DOCKER_LOGIN_PASSWORD"] = "PACKAGES_TOKEN".into();
            // An explicit plugins list in the DSL replaces both Docker plugins.
            // Download on the agent before Docker mounts the checkout.
            if step["key"] == "cpp-linux" {
                step["plugins"]
                    .as_sequence_mut()
                    .context("Linux plugins")?
                    .push(serde_yaml::to_value(BTreeMap::from([(
                        "artifacts#v1.9.4",
                        BTreeMap::from([
                            ("download", "freehands_cpp"),
                            ("step", "build-cpp-linux"),
                        ]),
                    )]))?);
            }
        }
    }
    Ok(serde_yaml::to_string(&yaml)?)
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
    fn bazel_bootstrap_and_opt_in_benchmarks() -> Result<()> {
        let yaml: Value = serde_yaml::from_str(&generate()?)?;
        let job = step(&yaml, "bazel-linux")?;
        let commands = job["commands"].as_sequence().context("bazel commands")?;
        assert_eq!(commands.len(), 3);
        let test = commands[0].as_str().context("test command")?;
        assert!(test.starts_with("bazel test --config=ci_checks "));
        for target in [
            "//:host_tests",
            "//tools/ci:pipeline_test",
            "//gui:gui_test",
            "//code_modes/...",
            "//xtask:package_test",
        ] {
            assert!(test.split_whitespace().any(|arg| arg == target));
        }
        let archive = commands[1].as_str().context("archive check")?;
        assert!(archive.starts_with("bazel run --config=ci_linux "));
        assert!(archive.contains("//xtask:standard -- package --check"));
        assert_eq!(commands[2], "bash tools/ci/test.sh");
        let bench = step(&yaml, "bench-modes")?;
        assert_eq!(bench["if"], r#"build.message =~ /\[bench-modes\]/i"#);
        assert_eq!(bench["env"]["CRITERION_HOME"], "/cache/bkcache/criterion");
        Ok(())
    }

    #[test]
    fn cargo_is_confined_to_generator_bootstrap() -> Result<()> {
        let mirror: Value =
            serde_yaml::from_str(include_str!("../../../../.buildkite/pipeline.yml"))?;
        let bootstrap = &mirror["steps"][0];
        assert!(!generate()?.contains("cargo "));
        assert!(
            include_str!("../../../../.cargo/config.toml").contains(r#"target = "host-tuple""#)
        );
        let entry = format!(
            "{}/x86_64-unknown-linux-gnu/debug/gen_ci_pipeline",
            bootstrap["env"]["CARGO_TARGET_DIR"]
                .as_str()
                .unwrap_or_default()
        );
        assert!(
            bootstrap["command"]
                .as_str()
                .is_some_and(|s| s.contains(&entry))
        );
        Ok(())
    }

    #[test]
    fn bazel_and_cargo_pins_match() -> Result<()> {
        let module = include_str!("../../../../MODULE.bazel");
        let cargo = include_str!("../../../../Cargo.toml");
        let rust = include_str!("../../../../rust-toolchain.toml")
            .split('"')
            .nth(1)
            .context("Rust version")?;
        assert!(module.contains(&format!("version = \"{rust}\"")));
        let script = include_str!("../../v8.sh");
        let version = script
            .split("local version=")
            .nth(1)
            .and_then(|s| s.split_whitespace().next())
            .context("V8 version")?;
        assert!(cargo.contains(&format!("v8 = \"={version}\"")));
        assert!(module.contains(&format!("/releases/download/v{version}/")));
        let mut digests = 0;
        let mut target = None;
        for line in script.lines() {
            if let Some((triple, _)) = line.trim().split_once(')')
                && triple.contains('-')
                && !triple.contains(' ')
            {
                target = Some(triple);
            }
            if let Some((_, value)) = line.split_once("sha=") {
                let digest = value.split_whitespace().next().context("V8 SHA256")?;
                assert_eq!(hex::decode(digest)?.len(), 32);
                let triple = target.take().context("missing V8 target")?;
                assert!(
                    module
                        .lines()
                        .any(|entry| entry.trim().starts_with(&format!("\"{triple}\": "))
                            && entry.contains(digest)),
                    "V8 checksum mismatch for {triple}"
                );
                digests += 1;
            }
        }
        assert_eq!(digests, 3);
        Ok(())
    }

    #[test]
    fn linux_containers_share_the_published_image() -> Result<()> {
        let yaml: Value = serde_yaml::from_str(&generate()?)?;
        let publish = step(&yaml, "publish")?;
        assert!(publish["plugins"].is_null());
        let build = publish["commands"][1].as_str().unwrap_or_default();
        let dockerfile = include_str!("../../Dockerfile");
        let toolchain = include_str!("../../../../rust-toolchain.toml");
        let rust = toolchain.split('"').nth(1).unwrap_or_default();
        assert!(dockerfile.contains(&format!("FROM rust:{rust}-bookworm")));
        for key in [
            "bazel-linux",
            "bench-modes",
            "build-cpp-linux",
            "cpp-linux",
            "cpp-windows",
            "package-linux",
        ] {
            let job = step(&yaml, key)?;
            assert_eq!(job["secrets"]["DOCKER_LOGIN_PASSWORD"], "PACKAGES_TOKEN");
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
            assert_eq!(
                docker["volumes"][0],
                "/tmp/freehands-bazel-cache:/cache/bkcache"
            );
            let cache = if key == "cpp-windows" {
                "freehands-windows-cross"
            } else if key == "build-cpp-linux" {
                "freehands-linux-llvm"
            } else {
                "freehands-linux"
            };
            assert_eq!(job["cache"]["name"], cache);
            assert_eq!(job["cache"]["paths"][0], "/tmp/freehands-bazel-cache");
        }
        Ok(())
    }

    #[test]
    fn linux_llvm_cache_survives_test_failures() -> Result<()> {
        let yaml: Value = serde_yaml::from_str(&generate()?)?;
        let build = step(&yaml, "build-cpp-linux")?;
        let test = step(&yaml, "cpp-linux")?;
        assert_ne!(build["cache"]["name"], test["cache"]["name"]);
        assert_eq!(build["depends_on"][0], "publish");
        assert_eq!(test["depends_on"][1], build["key"]);
        assert_eq!(
            test["plugins"][2]["artifacts#v1.9.4"]["download"],
            build["artifact_paths"][0]
        );
        assert!(
            test["commands"][1]
                .as_str()
                .context("test")?
                .contains("--config=ci_linux_prebuilt")
        );
        Ok(())
    }

    #[test]
    fn windows_cpp_uses_same_build_artifact() -> Result<()> {
        let yaml: Value = serde_yaml::from_str(&generate()?)?;
        let producer = step(&yaml, "cpp-windows")?;
        assert_eq!(
            producer["if"],
            r#"build.message =~ /\[(windows-cpp|all-platforms)\]/i"#
        );
        assert_eq!(producer["artifact_paths"][0], "freehands_cpp.exe");
        assert!(
            producer["commands"][0]
                .as_str()
                .context("cross build")?
                .starts_with("bazel build --config=ci_windows_cross ")
        );
        assert!(
            step(&yaml, "run-windows")?["if"]
                .as_str()
                .context("Windows gate")?
                .contains("windows-cpp")
        );
        Ok(())
    }

    #[test]
    fn native_toolchains_are_change_filtered_and_isolated() -> Result<()> {
        let yaml: Value = serde_yaml::from_str(&generate_with("", "")?)?;
        assert!(yaml["secrets"].is_null());
        for key in ["CARGO_HOME", "CARGO_TARGET_DIR", "RUSTFLAGS"] {
            assert!(yaml["env"][key].is_null());
        }
        // bootstrap.sh hashes all four opam inputs, even on macOS.
        for (os, target, script) in [
            ("macos", "macos-arm64", "native-toolchain.sh"),
            ("windows", "windows-x64-msvc", "native-windows.ps1"),
        ] {
            let job = step(&yaml, &format!("toolchain-{os}"))?;
            assert_eq!(job["agents"]["queue"], format!("{os}-medium"));
            for key in ["plugins", "cache", "secrets", "depends_on"] {
                assert!(job[key].is_null(), "unexpected {os} {key}");
            }
            assert!(
                job["command"]
                    .as_str()
                    .context("expected a pipeline string")?
                    .ends_with(script)
            );
            assert!(job["artifact_paths"].is_null());
            assert_eq!(
                job["env"]["TOOLCHAIN_PACKAGE"],
                format!("freehands-toolchain-{target}")
            );
            let mut expected = vec![
                "rust-toolchain.toml",
                "code_modes/ocaml/toolchain/bootstrap.sh",
                "code_modes/ocaml/toolchain/freehands.opam",
                "code_modes/ocaml/toolchain/freehands.opam.locked",
                "code_modes/ocaml/toolchain/windows.patch",
                "tools/ci/native-toolchain.sh",
            ];
            if os == "windows" {
                expected.push("tools/ci/native-windows.ps1");
            }
            assert_eq!(job["if_changed"], serde_yaml::to_value(expected)?);
        }
        Ok(())
    }

    #[test]
    fn matching_inputs_skip_producers_but_keep_independent_native_checks() -> Result<()> {
        let all: Value = serde_yaml::from_str(&generate_with("", "")?)?;
        let mac = fingerprint(step(&all, "toolchain-macos")?)?;
        let windows = fingerprint(step(&all, "toolchain-windows")?)?;
        let yaml: Value = serde_yaml::from_str(&generate_with(&mac, &windows)?)?;
        for os in ["macos", "windows"] {
            let producer = format!("toolchain-{os}");
            assert!(step(&yaml, &producer).is_err());
            let gate = format!("run-{os}");
            let block = step(&yaml, &gate)?;
            assert_eq!(block["blocked_state"], "passed");
            assert_eq!(block["depends_on"], Value::Sequence(vec![]));
            assert!(
                block["if"]
                    .as_str()
                    .context("expected a pipeline string")?
                    .contains(&format!("({os}|"))
            );
            let job = step(&yaml, &format!("check-{os}"))?;
            if os == "macos" {
                assert_eq!(job["cache"]["name"], "freehands-macos");
                assert_eq!(job["cache"]["paths"][0], "/Users/Shared/freehands-cache");
                assert_eq!(
                    job["env"]["BAZELISK_HOME"],
                    "/Users/Shared/freehands-cache/bazelisk"
                );
            } else {
                assert!(job["cache"].is_null());
            }
            let mut dependencies = vec![gate];
            if os == "windows" {
                dependencies.push("cpp-windows".into());
            }
            assert_eq!(job["depends_on"], serde_yaml::to_value(dependencies)?);
            assert_eq!(job["agents"]["queue"], format!("{os}-medium"));
            assert_eq!(
                job["env"]["TOOLCHAIN_PACKAGE"],
                step(&all, &producer)?["env"]["TOOLCHAIN_PACKAGE"]
            );
            assert_eq!(
                hex::decode(
                    job["env"]["TOOLCHAIN_COMMIT"]
                        .as_str()
                        .context("expected a pipeline string")?
                )?
                .len(),
                20
            );
            assert_eq!(
                hex::decode(
                    job["env"]["TOOLCHAIN_SHA256"]
                        .as_str()
                        .context("expected a pipeline string")?
                )?
                .len(),
                32
            );
            for key in ["plugins", "secrets", "soft_fail", "if_changed"] {
                assert!(job[key].is_null(), "unexpected {os} {key}");
            }
        }
        let changed: Value = serde_yaml::from_str(&generate_with(&mac, "old")?)?;
        assert!(step(&changed, "toolchain-macos").is_err());
        assert!(step(&changed, "toolchain-windows").is_ok());
        Ok(())
    }

    #[test]
    fn release_requires_version_tag_and_all_platforms() -> Result<()> {
        let yaml: Value = serde_yaml::from_str(&generate()?)?;
        let publish = step(&yaml, "github-release")?;
        let tests = step(&yaml, "bazel-linux")?;
        assert!(tests["if"].is_null());
        assert_eq!(publish["if"], RELEASE_IF);
        assert!(RELEASE_IF.contains("build.tag =~ /^v"));
        assert!(RELEASE_IF.ends_with("$$/"));
        assert!(publish["plugins"].is_null());
        assert!(publish["cache"].is_null());
        assert!(publish["if_changed"].is_null());
        assert!(tests["if_changed"].is_null());
        assert_eq!(
            step(&yaml, "package-linux")?["depends_on"][0],
            "bazel-linux"
        );
        assert_eq!(
            publish["depends_on"],
            serde_yaml::to_value(["package-linux", "check-macos", "check-windows"])?
        );
        Ok(())
    }

    #[test]
    fn linux_checks_run_once_before_optional_packaging() -> Result<()> {
        let yaml: Value = serde_yaml::from_str(&generate()?)?;
        for key in ["lint", "build-tests", "test", "release-test-linux"] {
            assert!(step(&yaml, key).is_err());
        }
        assert_eq!(step(&yaml, "bazel-linux")?["depends_on"][0], "publish");
        let package = step(&yaml, "package-linux")?;
        assert_eq!(package["depends_on"][0], "bazel-linux");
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
