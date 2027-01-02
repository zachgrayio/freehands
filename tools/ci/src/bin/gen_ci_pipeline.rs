//! The UI runs this with Cargo. Only the generated pipeline goes to stdout.
use rust_buildkite::{Pipeline, pipeline};
use std::env;

fn main() {
    let tag = env::var("BUILDKITE_TAG").unwrap_or_default();
    let branch = env::var("BUILDKITE_BRANCH").unwrap_or_default();
    let message = env::var("BUILDKITE_MESSAGE")
        .unwrap_or_default()
        .to_lowercase();
    let pipeline = generate(&branch, &tag, &message);
    println!("{}", pipeline.inline_upload().render());
}

fn is_ocaml_sdk_tag(tag: &str) -> bool {
    let Some(num) = tag.strip_prefix("ocaml-sdk-v") else {
        return false;
    };
    !num.is_empty() && !num.starts_with('0') && num.bytes().all(|b| b.is_ascii_digit())
}

fn generate_ocaml_sdk() -> Pipeline {
    pipeline! {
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
    }
}

fn generate(branch: &str, tag: &str, message: &str) -> Pipeline {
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
    // Wildcards skip manual targets. Check the Rust helpers without their runtime data.
    // Bazel must resolve headless_core, peer_stress and package: BUILD comprehensions
    // generate their names, which the bootstrap validator can't see.
    let check_targets = "//... //src:headless_core //src/bin:terminal //code_modes/cpp:prelude \
                         //examples:pilot_plan //tools/distribution:package //tools/worker_bench:protocol \
                         //tools/worker_bench:inspectors //tools/worker_bench:helpers";
    let linux_flags = ["--config=ci_linux", mode, "--config=ci"];
    let macos_flags = ["--config=ci_macos", mode, "--config=ci"];
    let windows_flags = ["--config=ci_windows", mode, "--config=ci"];
    let stress_flags = [
        "--nocache_test_results",
        "--test_arg=--ignored",
        "--test_arg=--exact",
        "--test_arg=capacity_rollover",
    ];
    let package_args = (!tagged).then_some("--check");
    let audit = pre_merge && message.contains("[bench-audit]");
    let audit_flags = [
        "--test_arg=--ignored",
        "--test_arg=--nocapture",
        "--test_arg=audit_burst",
        "--test_output=all",
    ];
    let benchmark = message.contains("[bench-modes]");
    let benchmark_targets = [
        "//tools/worker_bench:protocol",
        "//tools/worker_bench:inspectors",
        "//tools/worker_bench:helpers",
    ];
    let archive = |path: &'static str| tagged.then_some(path);
    let benchmark_artifacts = ((pre_merge || tagged) && benchmark).then_some("criterion/**/*");

    pipeline! {
        agents: { queue: "linux-medium" },
        allowed_commands: ["bash", "powershell.exe", "bazel"],
        // Multiple invocations per job. BuildBuddy owns the BEP, not the host agent.
        use_buildkite_job_invocation_id: false,
        set_build_event_binary_file_path: false,
        set_execution_log_compact_file_path: false,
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
        presets: {
            verification: {
                if_changed: {
                    when: pre_merge && !benchmark && !audit,
                    include: "**",
                    exclude: ["README.md", "docs/**"]
                }
            }
        },
        steps: [
            if pre_merge {
                command {
                    preset: "verification",
                    key: "checks", label: "Rust checks", agents: { queue: "linux-small" },
                    timeout_in_minutes: 45,
                    cache: { name: "freehands-linux-repos", paths: ["/tmp/freehands-repos"], size: "30g" },
                    commands: [
                        bazel_build! {
                            flags: ["--config=ci_checks", runtime!(mode), "--config=ci"],
                            validate_targets: false,
                            target_patterns: runtime!(check_targets)
                        }
                    ]
                }
            },
            command {
                preset: "verification",
                key: "linux", label: "Linux", depends_on: [..checks],
                timeout_in_minutes: 120,
                cache: { name: "freehands-linux-repos", paths: ["/tmp/freehands-repos"], size: "30g" },
                env: { CRITERION_HOME: "/workdir/criterion" },
                commands: [
                    bazel_test! { flags: [..linux_flags], target_patterns: "//..." },
                    bazel_test! {
                        flags: [..stress_flags, ..linux_flags],
                        validate_targets: false,
                        target_patterns: "//tests:peer_stress"
                    },
                    bazel_run! {
                        flags: [..linux_flags],
                        validate_targets: false,
                        target_patterns: "//tools/distribution:package",
                        args: [..package_args]
                    },
                    if audit {
                        bazel_test! {
                            flags: [..audit_flags, ..linux_flags],
                            validate_targets: false,
                            target_patterns: "//tests:protocol"
                        }
                    },
                    if benchmark {
                        bazel_build! { flags: [..linux_flags], target_patterns: "//src/bin:freehands" },
                        for target in benchmark_targets {
                            bazel_run! {
                                flags: [..linux_flags],
                                target_patterns: runtime!(target),
                                args: ["--bench"]
                            }
                        }
                    }
                ],
                artifact_paths: [..archive("freehands-linux-x86_64.tar.gz"), ..benchmark_artifacts]
            },
            command {
                preset: "verification",
                key: "macos", label: "macOS", depends_on: [..checks],
                no_default_plugins: true, agents: { queue: "macos-medium" },
                timeout_in_minutes: 120,
                cache: { name: "freehands-macos-repos", paths: ["/Users/Shared/freehands-repos"], size: "20g" },
                commands: [
                    bazel_test! { flags: [..macos_flags], target_patterns: "//..." },
                    bazel_test! {
                        flags: [..stress_flags, ..macos_flags],
                        validate_targets: false,
                        target_patterns: "//tests:peer_stress"
                    },
                    bazel_run! {
                        flags: [..macos_flags],
                        validate_targets: false,
                        target_patterns: "//tools/distribution:package",
                        args: [..package_args]
                    },
                    if audit {
                        bazel_test! {
                            flags: [..audit_flags, ..macos_flags],
                            validate_targets: false,
                            target_patterns: "//tests:protocol"
                        }
                    }
                ],
                artifact_paths: [..archive("freehands-macos-arm64.tar.gz")]
            },
            command {
                preset: "verification",
                key: "windows", label: "Windows", depends_on: [..checks],
                no_default_plugins: true, agents: { queue: "windows-medium" },
                timeout_in_minutes: 120,
                commands: [
                    cmd!("powershell.exe -NoProfile -NonInteractive -File tools/ci/native-windows.ps1"),
                    bazel_test! { flags: [..windows_flags], target_patterns: "//..." },
                    bazel_run! {
                        flags: [..windows_flags],
                        validate_targets: false,
                        target_patterns: "//tools/distribution:package",
                        args: [..package_args]
                    },
                    if audit {
                        bazel_test! {
                            flags: [..audit_flags, ..windows_flags],
                            validate_targets: false,
                            target_patterns: "//tests:protocol_windows"
                        }
                    }
                ],
                artifact_paths: [..archive("freehands-windows-x64.zip")]
            },
            command {
                key: "release", label: "Draft release", no_default_plugins: true,
                depends_on: ["linux", "macos", "windows"],
                r#if: r#"build.tag =~ /^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$$/"#,
                timeout_in_minutes: 15,
                commands: [cmd!("bash tools/ci/github-release.sh")]
            }
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_buildkite::{
        CommandStep, CommandStepArtifactPaths, CommandStepCommand, DependsOn, DependsOnListItem,
        IfChanged, IfChangedObjectExclude, IfChangedObjectInclude, Plugins, Step,
    };

    fn command(step: &Step) -> &CommandStep {
        let Step::CommandStep(command) = step else {
            panic!("expected command step")
        };
        command
    }

    fn scripts(step: &Step) -> &[String] {
        let step = command(step);
        match step.commands.as_ref().or(step.command.as_ref()) {
            Some(CommandStepCommand::Array(commands)) => commands,
            Some(CommandStepCommand::String(cmd)) => std::slice::from_ref(cmd),
            None => panic!("expected a command"),
        }
    }

    fn artifacts(step: &Step) -> &[String] {
        match &command(step).artifact_paths {
            None => &[],
            Some(CommandStepArtifactPaths::Array(paths)) => paths,
            _ => panic!("expected artifact list"),
        }
    }

    fn dependencies(step: &Step) -> Vec<&str> {
        match &command(step).depends_on {
            None => Vec::new(),
            Some(DependsOn::DependsOnList(deps)) => deps
                .iter()
                .map(|item| match item {
                    DependsOnListItem::String(key) => key.as_str(),
                    _ => panic!("expected step key"),
                })
                .collect(),
            _ => panic!("expected dependency list"),
        }
    }

    fn key(step: &Step) -> &str {
        step.key().expect("named step")
    }

    #[test]
    fn every_bazel_invocation_enables_ci_once() {
        for (branch, tag, message) in [
            ("pr", "", ""),
            ("pr", "", "[bench-modes]"),
            ("main", "", ""),
            ("main", "", "[bench-modes]"),
            ("main", "v1.2.3", ""),
            ("release", "v1.2.3", "[bench-modes]"),
        ] {
            let pipeline = generate(branch, tag, message);
            let steps = pipeline.steps.as_slice();
            let (mode, native) = if branch == "main" || !tag.is_empty() {
                ("opt", steps)
            } else {
                let checks = &steps[0];
                assert_eq!(key(checks), "checks");
                assert!(command(checks).depends_on.is_none());
                assert!(command(checks).artifact_paths.is_none());
                assert!(matches!(&command(checks).plugins, Some(Plugins::List(_))));
                let gate = scripts(checks);
                assert_eq!(gate.len(), 1);
                assert!(gate[0].starts_with("bazel build ") && gate[0].contains("//..."));
                assert!(gate[0].contains("--compilation_mode=fastbuild"));
                assert!(gate[0].contains("--config=ci_checks "));
                assert!(gate[0].contains("--config=ci "));
                ("fastbuild", &steps[1..])
            };
            let platforms = ["linux", "macos", "windows"];
            assert_eq!(native.len(), 4);
            assert!(matches!(
                &command(&native[0]).plugins,
                Some(Plugins::List(_))
            ));
            assert!(native[1..].iter().all(|s| command(s).plugins.is_none()));
            assert_eq!(key(&native[3]), "release");
            assert_eq!(dependencies(&native[3]), platforms);
            for (step, os) in native.iter().zip(platforms) {
                assert_eq!(key(step), os);
                if mode == "opt" {
                    assert!(
                        command(step).depends_on.is_none(),
                        "unexpected dependency: {os}"
                    );
                } else {
                    assert_eq!(dependencies(step), ["checks"]);
                }
                if tag.is_empty() {
                    if os == "linux" && branch != "main" && !message.is_empty() {
                        assert_eq!(artifacts(step), ["criterion/**/*"]);
                    } else {
                        assert!(
                            command(step).artifact_paths.is_none(),
                            "unexpected upload on {branch}: {os}"
                        );
                    }
                } else {
                    let extension = if os == "windows" { ".zip" } else { ".tar.gz" };
                    assert!(artifacts(step).iter().any(|p| p.ends_with(extension)));
                }
                let commands = scripts(step);
                // All three jobs finish their normal checks with packaging. Only Linux
                // appends a build and three benchmark runs when explicitly requested.
                let benchmarks = os == "linux" && message.contains("[bench-modes]");
                assert_eq!(commands.len(), if benchmarks { 7 } else { 3 }, "{os}");
                if benchmarks {
                    let [_, _, _, build, protocol, inspectors, helpers] = commands else {
                        unreachable!()
                    };
                    assert!(build.ends_with("//src/bin:freehands"));
                    assert!(protocol.ends_with("//tools/worker_bench:protocol -- --bench"));
                    assert!(inspectors.ends_with("//tools/worker_bench:inspectors -- --bench"));
                    assert!(helpers.ends_with("//tools/worker_bench:helpers -- --bench"));
                }
                let stress = commands
                    .iter()
                    .find(|cmd| cmd.ends_with("//tests:peer_stress"));
                assert_eq!(stress.is_some(), os != "windows");
                if let Some(stress) = stress {
                    assert!(stress.contains("--test_arg=capacity_rollover"));
                    assert!(stress.contains("--nocache_test_results"));
                }
                let bazel = commands.iter().filter(|cmd| cmd.starts_with("bazel "));
                let test = bazel.clone().next().expect("native test");
                assert!(test.starts_with("bazel test ") && test.contains("//..."));
                assert!(commands[2].ends_with(if tag.is_empty() {
                    "//tools/distribution:package -- --check"
                } else {
                    "//tools/distribution:package"
                }));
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
    }

    #[test]
    fn audit_benchmark_uses_each_native_protocol_runner() {
        let pipeline = generate("experiment", "", "[bench-audit]");
        for os in ["linux", "macos", "windows"] {
            let step = pipeline
                .steps
                .iter()
                .find(|s| key(s) == os)
                .expect("native step");
            let cmd = scripts(step).last().expect("benchmark");
            assert!(cmd.contains("--test_arg=audit_burst"));
            assert!(cmd.ends_with(if os == "windows" {
                "//tests:protocol_windows"
            } else {
                "//tests:protocol"
            }));
        }
    }

    #[test]
    fn only_pre_merge_jobs_filter_out_documentation() {
        for (branch, tag, message, filtered) in [
            ("feature", "", "", true),
            ("feature", "", "[bench-modes]", false),
            ("feature", "", "[bench-audit]", false),
            ("main", "", "", false),
            ("release", "v1.2.3", "", false),
            ("release", "ocaml-sdk-v1", "", false),
        ] {
            let pipeline = generate(branch, tag, message);
            for step in pipeline.steps.iter() {
                let filter = &command(step).if_changed;
                if filtered && key(step) != "release" {
                    let Some(IfChanged::Object {
                        include: IfChangedObjectInclude::Array(include),
                        exclude: Some(IfChangedObjectExclude::Array(exclude)),
                    }) = filter
                    else {
                        panic!("missing filter on {}", key(step))
                    };
                    assert_eq!(include, &["**"]);
                    assert_eq!(exclude, &["README.md", "docs/**"]);
                } else {
                    assert!(filter.is_none(), "unexpected filter on {}", key(step));
                }
            }
        }
    }

    #[test]
    fn checks_use_the_small_linux_queue_and_native_plugins() {
        let pipeline = generate("pr", "", "");
        let checks = command(&pipeline.steps[0]);
        assert_eq!(checks.timeout_in_minutes.expect("timeout").get(), 45);
        let output = pipeline.inline_upload().render();
        assert!(output.contains("linux-small"));
        assert_eq!(output.matches("secrets#v2.7.0").count(), 2);
        assert_eq!(output.matches("docker-login#v3.1.0").count(), 2);
        assert_eq!(output.matches("docker#v5.14.0").count(), 2);
    }

    #[test]
    fn ocaml_sdk_tags_generate_dedicated_release_pipeline() {
        assert!(is_ocaml_sdk_tag("ocaml-sdk-v1"));
        assert!(is_ocaml_sdk_tag("ocaml-sdk-v12"));
        assert!(!is_ocaml_sdk_tag("ocaml-sdk-v0"));
        assert!(!is_ocaml_sdk_tag("ocaml-sdk-v"));
        assert!(!is_ocaml_sdk_tag("v1.0.0"));

        let pipeline = generate("main", "ocaml-sdk-v1", "");
        let steps = pipeline.steps.as_slice();
        assert_eq!(
            steps.iter().map(key).collect::<Vec<_>>(),
            ["sdk-linux", "sdk-macos", "sdk-windows", "sdk-release"]
        );
        assert!(matches!(
            &command(&steps[0]).plugins,
            Some(Plugins::List(_))
        ));
        assert!(steps[1..].iter().all(|s| command(s).plugins.is_none()));
        assert_eq!(
            dependencies(&steps[3]),
            ["sdk-linux", "sdk-macos", "sdk-windows"]
        );
        assert_eq!(
            artifacts(&steps[0]),
            ["ocaml-sdk-x86_64-unknown-linux-gnu.tar.gz"]
        );
        assert_eq!(
            artifacts(&steps[1]),
            ["ocaml-sdk-aarch64-apple-darwin.tar.gz"]
        );
        assert_eq!(
            artifacts(&steps[2]),
            ["ocaml-sdk-x86_64-pc-windows-msvc.zip"]
        );
    }
}
