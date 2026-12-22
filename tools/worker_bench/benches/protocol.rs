//! Measure actual framed worker calls, not host scheduling or model latency.
use criterion::Criterion;
use freehands_code_mode::{self as wire, Action, Capabilities, Host, VERSION, Worker};
use std::{
    collections::BTreeMap,
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        self.0.stdin.take();
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
impl Process {
    fn spawn(exe: &Path, dir: &Path) -> Self {
        Self(
            Command::new(exe)
                .current_dir(dir)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .expect("launch worker"),
        )
    }
    fn call(&mut self, msg: Host<'_>) -> Worker {
        let data = wire::encode(&msg, wire::HOST_LIMIT).expect("encode request");
        self.0
            .stdin
            .as_mut()
            .expect("worker stdin")
            .write_all(&data)
            .expect("write frame");
        let mut out = Vec::new();
        assert!(
            wire::receive(self.0.stdout.as_mut().expect("worker stdout"), &mut out)
                .expect("read frame"),
            "unexpected worker EOF"
        );
        assert!(out.len() <= wire::WORKER_LIMIT, "oversize reply");
        serde_json::from_slice(&out).expect("decode response")
    }
    fn init(&mut self, check_only: bool) -> Capabilities {
        let Worker::Ready {
            protocol: VERSION,
            capabilities,
            ..
        } = self.call(Host::Initialize {
            protocol: VERSION,
            check_only,
        })
        else {
            panic!("handshake failed")
        };
        capabilities
    }
    fn execute(&mut self, action: Action, code: &str, output: &Path) -> usize {
        let reply = self.call(Host::Execute {
            action,
            code: code.into(),
            description: "benchmark".into(),
            table_path: None,
            output: output.to_str().expect("UTF-8 output path").into(),
            env: vec![],
        });
        let Worker::Completed {
            status: 0, depth, ..
        } = reply
        else {
            panic!("{code}: {:?}", fs::read_to_string(output))
        };
        depth
    }
}

// Fixed work per trial, closed loop: every client waits for a verified reply
// before submitting again. Never pipeline calls to a persistent interpreter.
fn throughput(name: &str, exe: &Path, dir: &Path, template: &str, caps: Capabilities) {
    const TRIALS: usize = 5;
    for (action, clients, requests) in [
        (Action::Eval, 1, 32),
        (Action::Inspect, 1, 8),
        (Action::Inspect, 4, 8),
    ] {
        if !caps.supports(action) {
            continue;
        }
        let connect = || {
            let mut p = Process::spawn(exe, dir);
            assert_eq!(p.init(false), caps, "capabilities changed");
            p
        };
        let mut rates = Vec::new();
        for trial in 0..TRIALS {
            let batch: Vec<_> = (0..requests)
                .map(|i| {
                    let id = trial * requests + i;
                    (
                        template.replace('@', &id.to_string()),
                        (10000 + id).to_string(),
                        dir.join(format!("reply-{trial}-{i}")),
                    )
                })
                .collect();
            let mut session = (action == Action::Eval).then(connect);
            let verify = |p: &mut Process, i: usize| {
                let (code, expected, output) = &batch[i];
                p.execute(action, code, output);
                let text = fs::read_to_string(output).expect("read result");
                assert!(
                    text.contains(expected),
                    "{name}: expected {expected}, got {text}"
                );
            };
            let start = Instant::now();
            if let Some(p) = &mut session {
                for i in 0..requests {
                    verify(p, i);
                }
            } else {
                std::thread::scope(|scope| {
                    for lane in 0..clients {
                        let verify = &verify;
                        let connect = &connect;
                        scope.spawn(move || {
                            for i in (lane..requests).step_by(clients) {
                                verify(&mut connect(), i);
                            }
                        });
                    }
                });
            }
            let elapsed = start.elapsed().as_secs_f64();
            rates.push(requests as f64 / elapsed);
            println!(
                "{name}/{action:?} clients={clients} trial={} completed={requests} seconds={elapsed:.6}",
                trial + 1
            );
        }
        rates.sort_by(f64::total_cmp);
        println!(
            "{name}/{action:?} clients={clients} verified/s median={:.2} range={:.2}..{:.2}",
            rates[TRIALS / 2],
            rates[0],
            rates[TRIALS - 1]
        );
    }
}

fn main() {
    let mut criterion = (!env::args().any(|arg| arg == "--throughput")).then(|| {
        Criterion::default()
            .without_plots()
            .sample_size(10)
            .warm_up_time(Duration::from_millis(200))
            .measurement_time(Duration::from_secs(1))
            .configure_from_args()
    });
    let root = env::var_os("BUILD_WORKSPACE_DIRECTORY")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("../.."));
    let dirs = env::var_os("FREEHANDS_BENCH_DIRS")
        .unwrap_or_else(|| root.join("bazel-bin/src/bin").into_os_string());
    let mut found = 0;
    for entry in fs::read_dir(root.join("code_modes")).expect("list providers") {
        let path = entry.expect("read provider entry").path();
        let fixture = path.join("benchmarks.json");
        if !fixture.is_file() {
            continue;
        }
        let name = path
            .file_name()
            .expect("provider directory name")
            .to_str()
            .expect("UTF-8 provider name");
        let Some(exe) = env::split_paths(&dirs)
            .map(|d| d.join(format!("freehands_{name}{}", env::consts::EXE_SUFFIX)))
            .find(|p| p.is_file())
        else {
            eprintln!("Skipping unavailable worker {name}");
            continue;
        };
        let exe = std::path::absolute(exe).expect("resolve worker");
        let workloads: BTreeMap<String, String> =
            serde_json::from_slice(&fs::read(fixture).expect("read workloads"))
                .expect("parse workloads");
        found += 1;
        let tmp = tempfile::tempdir().expect("create tempdir");
        let dir = tmp.path();
        let output = dir.join("out");
        let written = dir.join("result.txt");
        fs::write(dir.join("fixture.txt"), "abc\n".repeat(16384)).expect("write fixture");
        let spawn = || Process::spawn(&exe, dir);
        let caps = spawn().init(false);
        let Some(c) = &mut criterion else {
            throughput(name, &exe, dir, &workloads["eval"], caps);
            continue;
        };
        let mut group = c.benchmark_group(name);
        for name in [
            "prompt_cold",
            "startup",
            "eval",
            "inspect",
            "inspect_cold",
            "binding",
            "stack",
            "pop",
            "check",
            "check_cold",
            "read",
            "write",
            "count",
        ] {
            let op = name.strip_suffix("_cold").unwrap_or(name);
            let cold = op == "startup" || name != op;
            let action = match op {
                "inspect" => Action::Inspect,
                "stack" => Action::Stack,
                "pop" => Action::Pop,
                _ => Action::Eval,
            };
            if !caps.supports(action) || (op == "check" && !caps.diagnostics) {
                continue;
            }
            let template = match op {
                "prompt" | "startup" | "stack" | "pop" => "",
                "inspect" | "check" => &workloads["eval"],
                other => match workloads.get(other) {
                    Some(s) => s,
                    None => continue,
                },
            };
            group.bench_function(name, |b| {
                b.iter_custom(|iters| {
                    let mut live = None;
                    let mut elapsed = Duration::ZERO;
                    for i in 0..iters {
                        let code = template.replace('@', &i.to_string());
                        if op == "write" && written.exists() {
                            fs::remove_file(&written).expect("remove prior output");
                        }
                        // Keep inspections and checks isolated even when timing only the
                        // method. Bound persistent history and retire outside both timers.
                        if !caps.persistent || cold || matches!(op, "inspect" | "check") || i % 128 == 0 {
                            live = None;
                        }
                        let launch = cold.then(Instant::now);
                        let p = live.get_or_insert_with(|| {
                            let mut p = spawn();
                            // Prompt is a first-frame request, not legal after initialize.
                            if op != "prompt" {
                                p.init(op == "check");
                            }
                            p
                        });
                        if matches!(op, "stack" | "pop") {
                            p.execute(Action::Eval, &workloads["eval"].replace('@', "0"), &output);
                        }
                        let start = launch.unwrap_or_else(Instant::now);
                        match op {
                            "startup" => elapsed += start.elapsed(),
                            "prompt" => {
                                let reply = p.call(Host::Prompt { protocol: VERSION });
                                elapsed += start.elapsed();
                                assert!(matches!(reply, Worker::Prompt { protocol: VERSION, .. }), "invalid prompt reply");
                            }
                            "check" => {
                                let reply = p.call(Host::Check { code: code.as_str().into() });
                                elapsed += start.elapsed();
                                assert!(matches!(reply, Worker::Diagnostics { errors } if errors.is_empty()), "unexpected diagnostics");
                            }
                            _ => {
                                let depth = p.execute(action, &code, &output);
                                elapsed += start.elapsed();
                                if op == "pop" {
                                    assert_eq!(depth, 0, "pop restores depth");
                                }
                            }
                        }
                        let expected = match op {
                            "eval" | "inspect" => (10000 + i).to_string(),
                            "read" => "65536".into(),
                            "count" => "16384".into(),
                            "write" => {
                                assert_eq!(fs::read_to_string(&written).expect("read written fixture"), format!("10000-{i}"), "written content");
                                continue;
                            }
                            _ => continue,
                        };
                        let actual = fs::read_to_string(&output).expect("read cell output");
                        assert!(actual.contains(&expected), "{op}: {actual}");
                    }
                    elapsed
                });
            });
        }
        group.finish();
    }
    assert!(
        found > 0,
        "Set FREEHANDS_BENCH_DIRS to directories containing provider executables"
    );
    if let Some(c) = criterion {
        c.final_summary();
    }
}
