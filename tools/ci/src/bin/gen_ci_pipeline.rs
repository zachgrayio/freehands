//! The UI runs this with Cargo. Only the generated pipeline goes to stdout.
use anyhow::Result;
use rust_buildkite::{bazel_build, bazel_run, bazel_test, pipeline};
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

fn commands(platform: &str, optimized: bool, message: &str) -> Vec<String> {
    let config = format!("--config=ci_{platform}");
    let mode = if optimized {
        "--compilation_mode=opt"
    } else {
        "--compilation_mode=fastbuild"
    };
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

    let tests = if platform == "linux" {
        // Include the manual Rust targets in the same Clippy and Rustfmt graph.
        ci!(bazel_test! {
            config: "checks",
            target_patterns: runtime!("//... //src/bin:terminal //code_modes/cpp:prelude //tools/worker_bench:protocol //tools/worker_bench:helpers")
        })
    } else {
        ci!(bazel_test! { target_patterns: runtime!("//...") })
    };
    let mut steps = vec![tests];
    if platform != "windows" {
        for n in [16, 12, 16] {
            steps.push(ci!(bazel_test! {
                flags: ["--nocache_test_results", runtime!(format!("--test_env=FREEHANDS_STRESS_COUNT={n}")),
                        "--test_arg=--exact", "--test_arg=concurrent_agents"],
                target_patterns: runtime!("//tests:peer_stress")
            }));
        }
    }
    steps.push(if optimized {
        ci!(bazel_run! { target_patterns: runtime!("//xtask:standard"), args: ["package"] })
    } else {
        ci!(bazel_run! { target_patterns: runtime!("//xtask:standard"), args: ["package", "--check"] })
    });
    if message.contains("[cpp]")
        || message.contains("[all-platforms]")
        || (platform == "windows" && message.contains("[windows-cpp]"))
    {
        steps.push(ci!(
            bazel_test! { target_patterns: runtime!("//code_modes/cpp:smoke") }
        ));
        steps.push(ci!(bazel_run! { target_patterns: runtime!("//src/bin/full:freehands"), args: ["code_mode", "check", "cpp"] }));
    }
    if platform == "linux" && message.contains("[bench-modes]") {
        steps.push(ci!(
            bazel_build! { target_patterns: runtime!("//src/bin/full:freehands") }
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

fn generate(branch: &str, tag: &str, message: &str) -> Result<String> {
    // A build uses one graph throughout. Only main and release tags produce archives.
    let optimized = branch == "main" || !tag.is_empty();
    let archive =
        |path: &str| -> Vec<String> { optimized.then(|| path.to_owned()).into_iter().collect() };
    let mut linux_artifacts = archive("freehands-linux-x86_64.tar.gz");
    if message.contains("[bench-modes]") {
        linux_artifacts.push("criterion/**/*".into());
    }
    let pipeline = pipeline! {
        agents: { queue: "linux-medium" },
        allowed_commands: ["bash", "powershell.exe", "bazel"],
        env: { RUST_BACKTRACE: "1", GIT_LFS_SKIP_SMUDGE: "1" },
        steps: [
            command {
                key: "linux", label: "Linux",
                timeout_in_minutes: 120,
                cache: { name: "freehands-linux-repos", paths: ["/tmp/freehands-repos"], size: "30g" },
                env: { CRITERION_HOME: "/workdir/criterion" },
                plugins: [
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
                commands: runtime!(commands("linux", optimized, message)),
                artifact_paths: runtime!(linux_artifacts)
            },
            command {
                key: "macos", label: "macOS", agents: { queue: "macos-medium" },
                timeout_in_minutes: 120,
                cache: { name: "freehands-macos-repos", paths: ["/Users/Shared/freehands-repos"], size: "20g" },
                commands: runtime!(commands("macos", optimized, message)),
                artifact_paths: runtime!(archive("freehands-macos-arm64.tar.gz"))
            },
            command {
                key: "windows", label: "Windows", agents: { queue: "windows-medium" },
                timeout_in_minutes: 120,
                commands: [cmd!("powershell.exe -NoProfile -NonInteractive -File tools/ci/native-windows.ps1"),
                           ..commands("windows", optimized, message)],
                artifact_paths: runtime!(archive("freehands-windows-x64.zip"))
            },
            command {
                key: "release", label: "Draft release",
                depends_on: ["linux", "macos", "windows"],
                r#if: r#"build.tag =~ /^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$$/"#,
                timeout_in_minutes: 15,
                commands: [cmd!("bash tools/ci/github-release.sh")]
            }
        ]
    };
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
            ("pr", "", "[postmerge] [all-platforms] [bench-modes]"),
            ("main", "", ""),
            ("main", "v1.2.3", "[all-platforms] [bench-modes]"),
        ] {
            let yaml: Value = serde_yaml::from_str(&generate(branch, tag, message)?)?;
            let steps = yaml["steps"].as_sequence().expect("steps");
            assert_eq!(steps.len(), 4);
            for (step, os) in steps.iter().zip(["linux", "macos", "windows"]) {
                assert_eq!(step["key"], os);
                assert!(step["depends_on"].is_null());
                if branch == "pr" && message.is_empty() {
                    assert!(step["artifact_paths"].is_null());
                }
                let commands: Vec<String> = serde_yaml::from_value(step["commands"].clone())?;
                let mut bazel = commands
                    .iter()
                    .filter(|cmd| cmd.starts_with("bazel "))
                    .peekable();
                let test = bazel.peek().expect("native test");
                assert!(test.starts_with("bazel test ") && test.contains("//..."));
                assert!(commands.iter().any(|cmd| cmd.ends_with(
                    if branch != "main" && tag.is_empty() {
                        "//xtask:standard -- package --check"
                    } else {
                        "//xtask:standard -- package"
                    }
                )));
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
                    assert_eq!(
                        modes,
                        [if branch == "main" || !tag.is_empty() {
                            "opt"
                        } else {
                            "fastbuild"
                        }],
                        "{cmd}"
                    );
                    assert!(!cmd.contains("BUILDKITE_JOB_ID"));
                }
            }
        }
        Ok(())
    }
}
