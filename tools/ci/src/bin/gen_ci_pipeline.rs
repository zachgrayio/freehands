//! The UI runs this with Cargo. Only the generated pipeline goes to stdout.
use anyhow::Result;
use rust_buildkite::{
    IfChanged, IfChangedObjectExclude, IfChangedObjectInclude, Step, bazel_build, bazel_run,
    bazel_test, pipeline,
};
use std::env;

fn main() -> Result<()> {
    let tag = env::var("BUILDKITE_TAG").unwrap_or_default();
    let branch = env::var("BUILDKITE_BRANCH").unwrap_or_default();
    let message = env::var("BUILDKITE_MESSAGE")
        .unwrap_or_default()
        .to_lowercase();
    print!("{}", generate(&branch, &tag, &message)?);
    Ok(())
}

fn commands(platform: &str, mode: &str, tagged: bool, message: &str) -> Vec<String> {
    let config = format!("--config=ci_{platform}");
    // Multiple invocations per job. BuildBuddy owns the BEP, not the host agent.
    macro_rules! ci {
        ($verb:ident ! { $($fields:tt)* }) => {
            $verb! {
                use_buildkite_job_invocation_id: false,
                set_build_event_binary_file_path: false,
                set_execution_log_compact_file_path: false,
                config: "ci",
                flags: [runtime!(&config), runtime!(mode)],
                $($fields)*
            }
        };
    }

    if platform == "checks" {
        // Wildcards skip manual targets. Include the Rust helpers but not their runtime data.
        let targets = "//... //src:headless_core //src/bin:terminal //code_modes/cpp:prelude \
                       //examples:pilot_plan //tools/distribution:package //tools/worker_bench:protocol \
                       //tools/worker_bench:inspectors //tools/worker_bench:helpers";
        return vec![ci!(bazel_build! { target_patterns: runtime!(targets) })];
    }
    let mut steps = vec![ci!(bazel_test! { target_patterns: runtime!("//...") })];
    if platform != "windows" {
        steps.push(ci!(bazel_test! {
            flags: ["--nocache_test_results", "--test_arg=--ignored", "--test_arg=--exact", "--test_arg=capacity_rollover"],
            target_patterns: runtime!("//tests:peer_stress")
        }));
    }
    steps.push(if tagged {
        ci!(bazel_run! { target_patterns: runtime!("//tools/distribution:package") })
    } else {
        ci!(bazel_run! { target_patterns: runtime!("//tools/distribution:package"), args: ["--check"] })
    });
    if platform == "linux" && message.contains("[bench-modes]") {
        steps.push(ci!(
            bazel_build! { target_patterns: runtime!("//src/bin:freehands") }
        ));
        for target in ["protocol", "inspectors", "helpers"] {
            steps.push(ci!(bazel_run! {
                target_patterns: runtime!(format!("//tools/worker_bench:{target}")),
                args: ["--bench"]
            }));
        }
    }
    steps
}

fn is_ocaml_sdk_tag(tag: &str) -> bool {
    let Some(num) = tag.strip_prefix("ocaml-sdk-v") else {
        return false;
    };
    !num.is_empty() && !num.starts_with('0') && num.bytes().all(|b| b.is_ascii_digit())
}

fn generate_ocaml_sdk() -> Result<String> {
    let pipeline = pipeline! {
        agents: { queue: "linux-medium" },
        allowed_commands: ["bash", "powershell.exe", "python3"],
        env: { GIT_LFS_SKIP_SMUDGE: "1" },
        default_plugins: [
            { "secrets#v2.7.0": { variables: { DOCKER_LOGIN_PASSWORD: "PACKAGES_TOKEN" } } },
            { "docker-login#v3.1.0": {
                server: "packages.buildkite.com/zachgray/freehands-ci",
                username: "buildkite", "password-env": "DOCKER_LOGIN_PASSWORD"
            } },
            { "docker#v5.14.0": {
                image: "packages.buildkite.com/zachgray/freehands-ci/toolchain:1.100.1-r3",
                chown: true, "mount-buildkite-agent": false,
                "security-opts": ["seccomp=tools/ci/seccomp.json"], "shm-size": "1g"
            } }
        ],
        steps: [
            command {
                key: "sdk-linux", label: "OCaml SDK (Linux)",
                timeout_in_minutes: 60,
                commands: [cmd!("python3 code_modes/ocaml/toolchain/sdk.py")],
                artifact_paths: ["ocaml-sdk-x86_64-unknown-linux-gnu.tar.gz"]
            },
            command {
                key: "sdk-macos", label: "OCaml SDK (macOS)",
                no_default_plugins: true, agents: { queue: "macos-medium" },
                timeout_in_minutes: 60,
                commands: [cmd!("python3 code_modes/ocaml/toolchain/sdk.py")],
                artifact_paths: ["ocaml-sdk-aarch64-apple-darwin.tar.gz"]
            },
            command {
                key: "sdk-windows", label: "OCaml SDK (Windows)",
                no_default_plugins: true, agents: { queue: "windows-medium" },
                timeout_in_minutes: 60,
                commands: [cmd!("powershell.exe -NoProfile -NonInteractive -File tools/ci/package-ocaml-sdk.ps1")],
                artifact_paths: ["ocaml-sdk-x86_64-pc-windows-msvc.zip"]
            },
            command {
                key: "sdk-release", label: "Publish OCaml SDK", no_default_plugins: true,
                depends_on: ["sdk-linux", "sdk-macos", "sdk-windows"],
                r#if: r#"build.tag =~ /^ocaml-sdk-v[1-9][0-9]*$$/"#,
                timeout_in_minutes: 15,
                commands: [cmd!("bash tools/ci/github-ocaml-sdk-release.sh")]
            }
        ]
    };
    Ok(serde_yaml::to_string(&pipeline)?)
}

fn generate(branch: &str, tag: &str, message: &str) -> Result<String> {
    if is_ocaml_sdk_tag(tag) {
        return generate_ocaml_sdk();
    }
    // Main verifies the optimized package without retaining it in Buildkite.
    let tagged = !tag.is_empty();
    let pre_merge = branch != "main" && !tagged;
    let checks = pre_merge.then_some("checks");
    let mode = if pre_merge {
        "--compilation_mode=fastbuild"
    } else {
        "--compilation_mode=opt"
    };
    let archive =
        |path: &str| -> Vec<String> { tagged.then(|| path.to_owned()).into_iter().collect() };
    let mut linux_artifacts = archive("freehands-linux-x86_64.tar.gz");
    if (branch != "main" || tagged) && message.contains("[bench-modes]") {
        linux_artifacts.push("criterion/**/*".into());
    }
    let mut pipeline = pipeline! {
        agents: { queue: "linux-medium" },
        allowed_commands: ["bash", "powershell.exe", "bazel"],
        env: { RUST_BACKTRACE: "1", GIT_LFS_SKIP_SMUDGE: "1" },
        default_plugins: [
            { "secrets#v2.7.0": { variables: { DOCKER_LOGIN_PASSWORD: "PACKAGES_TOKEN" } } },
            { "docker-login#v3.1.0": {
                server: "packages.buildkite.com/zachgray/freehands-ci",
                username: "buildkite", "password-env": "DOCKER_LOGIN_PASSWORD"
            } },
            { "docker#v5.14.0": {
                image: "packages.buildkite.com/zachgray/freehands-ci/toolchain:1.100.1-r3",
                chown: true, "mount-buildkite-agent": false,
                "security-opts": ["seccomp=tools/ci/seccomp.json"], "shm-size": "1g",
                environment: ["CRITERION_HOME", "RUST_BACKTRACE"],
                volumes: ["/tmp/freehands-repos:/cache/bkcache/bazel/repos"]
            } }
        ],
        steps: [
            if pre_merge {
                command {
                    key: "checks", label: "Rust checks", agents: { queue: "linux-small" },
                    timeout_in_minutes: 45,
                    cache: { name: "freehands-linux-repos", paths: ["/tmp/freehands-repos"], size: "30g" },
                    commands: runtime!(commands("checks", mode, tagged, message))
                }
            },
            command {
                key: "linux", label: "Linux", depends_on: [..checks],
                timeout_in_minutes: 120,
                cache: { name: "freehands-linux-repos", paths: ["/tmp/freehands-repos"], size: "30g" },
                env: { CRITERION_HOME: "/workdir/criterion" },
                commands: runtime!(commands("linux", mode, tagged, message)),
                artifact_paths: runtime!(linux_artifacts)
            },
            command {
                key: "macos", label: "macOS", depends_on: [..checks],
                no_default_plugins: true, agents: { queue: "macos-medium" },
                timeout_in_minutes: 120,
                cache: { name: "freehands-macos-repos", paths: ["/Users/Shared/freehands-repos"], size: "20g" },
                commands: runtime!(commands("macos", mode, tagged, message)),
                artifact_paths: runtime!(archive("freehands-macos-arm64.tar.gz"))
            },
            command {
                key: "windows", label: "Windows", depends_on: [..checks],
                no_default_plugins: true, agents: { queue: "windows-medium" },
                timeout_in_minutes: 120,
                commands: [cmd!("powershell.exe -NoProfile -NonInteractive -File tools/ci/native-windows.ps1"),
                           ..commands("windows", mode, tagged, message)],
                artifact_paths: runtime!(archive("freehands-windows-x64.zip"))
            },
            command {
                key: "release", label: "Draft release", no_default_plugins: true,
                depends_on: ["linux", "macos", "windows"],
                r#if: r#"build.tag =~ /^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$$/"#,
                timeout_in_minutes: 15,
                commands: [cmd!("bash tools/ci/github-release.sh")]
            }
        ]
    };
    // Skipped dependencies don't skip their dependants. Apply the same native
    // upload-time filter to the checks gate and each platform job.
    if pre_merge && !message.contains("[bench-modes]") {
        let changes = IfChanged::Object {
            include: IfChangedObjectInclude::String("**".into()),
            exclude: Some(IfChangedObjectExclude::Array(vec![
                "README.md".into(),
                "**/README.md".into(),
                "docs/**".into(),
            ])),
        };
        for step in &mut pipeline.steps.0 {
            if step.key() != Some("release")
                && let Step::CommandStep(command) = step
            {
                command.if_changed = Some(changes.clone());
            }
        }
    }
    Ok(serde_yaml::to_string(&pipeline)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_yaml::Value;

    #[test]
    fn every_bazel_invocation_enables_ci_once() -> Result<()> {
        for (branch, tag, message) in [
            ("pr", "", ""),
            ("pr", "", "[bench-modes]"),
            ("main", "", ""),
            ("main", "", "[bench-modes]"),
            ("main", "v1.2.3", ""),
            ("release", "v1.2.3", "[bench-modes]"),
        ] {
            let yaml: Value = serde_yaml::from_str(&generate(branch, tag, message)?)?;
            let steps = yaml["steps"].as_sequence().expect("steps");
            let (mode, native) = if branch == "main" || !tag.is_empty() {
                assert_eq!(steps.len(), 4);
                assert!(!steps.iter().any(|step| step["key"] == "checks"));
                ("opt", steps.as_slice())
            } else {
                assert_eq!(steps.len(), 5);
                let checks = &steps[0];
                assert_eq!(checks["key"], "checks");
                assert_eq!(checks["agents"]["queue"], "linux-small");
                assert!(checks["depends_on"].is_null());
                assert!(checks["artifact_paths"].is_null());
                assert_eq!(checks["plugins"], steps[1]["plugins"]);
                let gate: Vec<String> = serde_yaml::from_value(checks["commands"].clone())?;
                assert_eq!(gate.len(), 1);
                assert!(gate[0].starts_with("bazel build ") && gate[0].contains("//..."));
                assert!(gate[0].contains("--compilation_mode=fastbuild"));
                assert!(gate[0].contains("--config=ci_checks "));
                assert!(gate[0].contains("--config=ci "));
                ("fastbuild", &steps[1..])
            };
            assert!(native[0]["plugins"].is_sequence());
            assert!(native[1..].iter().all(|step| step["plugins"].is_null()));
            assert_eq!(native[3]["key"], "release");
            assert_eq!(
                native[3]["depends_on"],
                serde_yaml::to_value(["linux", "macos", "windows"])?
            );
            for (step, os) in native.iter().zip(["linux", "macos", "windows"]) {
                assert_eq!(step["key"], os);
                if mode == "opt" {
                    assert!(step["depends_on"].is_null(), "unexpected dependency: {os}");
                } else {
                    assert_eq!(step["depends_on"], serde_yaml::to_value(["checks"])?);
                }
                if tag.is_empty() && (branch == "main" || message.is_empty()) {
                    assert!(
                        step["artifact_paths"].is_null(),
                        "unexpected upload on {branch}: {os}"
                    );
                } else if !tag.is_empty() {
                    let paths: Vec<String> =
                        serde_yaml::from_value(step["artifact_paths"].clone())?;
                    assert!(paths.iter().any(|path| path.ends_with(if os == "windows" {
                        ".zip"
                    } else {
                        ".tar.gz"
                    })));
                }
                let commands: Vec<String> = serde_yaml::from_value(step["commands"].clone())?;
                let stress = commands
                    .iter()
                    .find(|cmd| cmd.ends_with("//tests:peer_stress"));
                assert_eq!(stress.is_some(), os != "windows");
                if let Some(stress) = stress {
                    assert!(stress.contains("--test_arg=capacity_rollover"));
                    assert!(stress.contains("--nocache_test_results"));
                }
                let mut bazel = commands
                    .iter()
                    .filter(|cmd| cmd.starts_with("bazel "))
                    .peekable();
                let test = bazel.peek().expect("native test");
                assert!(test.starts_with("bazel test ") && test.contains("//..."));
                assert!(commands.iter().any(|cmd| cmd.ends_with(if tag.is_empty() {
                    "//tools/distribution:package -- --check"
                } else {
                    "//tools/distribution:package"
                })));
                for cmd in bazel {
                    for config in ["--config=ci".to_owned(), format!("--config=ci_{os}")] {
                        assert_eq!(
                            cmd.split_whitespace().filter(|arg| *arg == config).count(),
                            1,
                            "{cmd}"
                        );
                    }
                    let modes: Vec<_> = cmd
                        .split_whitespace()
                        .filter_map(|arg| arg.strip_prefix("--compilation_mode="))
                        .collect();
                    assert_eq!(modes, [mode], "{cmd}");
                    assert!(!cmd.contains("BUILDKITE_JOB_ID"));
                }
            }
        }
        Ok(())
    }

    #[test]
    fn only_pre_merge_jobs_filter_out_documentation() -> Result<()> {
        for (branch, tag, message, filtered) in [
            ("feature", "", "", true),
            ("feature", "", "[bench-modes]", false),
            ("main", "", "", false),
            ("release", "v1.2.3", "", false),
            ("release", "ocaml-sdk-v1", "", false),
        ] {
            let yaml: Value = serde_yaml::from_str(&generate(branch, tag, message)?)?;
            for step in yaml["steps"].as_sequence().expect("steps") {
                let key = step["key"].as_str().expect("key");
                let rule = &step["if_changed"];
                if filtered && key != "release" {
                    assert_eq!(rule["include"], "**", "{key}");
                    assert_eq!(
                        rule["exclude"],
                        serde_yaml::to_value(["README.md", "**/README.md", "docs/**"])?
                    );
                } else {
                    assert!(
                        rule.is_null(),
                        "unexpected filter for {branch} {tag} {message} {key}"
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn ocaml_sdk_tags_generate_dedicated_release_pipeline() -> Result<()> {
        assert!(is_ocaml_sdk_tag("ocaml-sdk-v1"));
        assert!(is_ocaml_sdk_tag("ocaml-sdk-v12"));
        assert!(!is_ocaml_sdk_tag("ocaml-sdk-v0"));
        assert!(!is_ocaml_sdk_tag("ocaml-sdk-v"));
        assert!(!is_ocaml_sdk_tag("v1.0.0"));

        let yaml: Value = serde_yaml::from_str(&generate("main", "ocaml-sdk-v1", "")?)?;
        let steps = yaml["steps"].as_sequence().expect("steps");
        assert_eq!(steps.len(), 4);
        let keys: Vec<&str> = steps
            .iter()
            .map(|step| step["key"].as_str().expect("key"))
            .collect();
        assert_eq!(
            keys,
            ["sdk-linux", "sdk-macos", "sdk-windows", "sdk-release"]
        );
        assert!(steps[0]["plugins"].is_sequence());
        assert!(steps[1..].iter().all(|step| step["plugins"].is_null()));
        assert_eq!(
            steps[3]["depends_on"],
            serde_yaml::to_value(["sdk-linux", "sdk-macos", "sdk-windows"])?
        );
        assert_eq!(
            steps[0]["artifact_paths"],
            serde_yaml::to_value(["ocaml-sdk-x86_64-unknown-linux-gnu.tar.gz"])?
        );
        assert_eq!(
            steps[1]["artifact_paths"],
            serde_yaml::to_value(["ocaml-sdk-aarch64-apple-darwin.tar.gz"])?
        );
        assert_eq!(
            steps[2]["artifact_paths"],
            serde_yaml::to_value(["ocaml-sdk-x86_64-pc-windows-msvc.zip"])?
        );
        Ok(())
    }
}
