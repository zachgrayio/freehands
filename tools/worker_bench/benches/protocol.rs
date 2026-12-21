//! Measure actual framed worker calls, not host scheduling or model latency.
use criterion::{Criterion, Throughput};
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

fn main() {
    let mut c = Criterion::default()
        .without_plots()
        .sample_size(10)
        .warm_up_time(Duration::from_millis(200))
        .measurement_time(Duration::from_secs(1))
        .configure_from_args();
    let root = env::var_os("BUILD_WORKSPACE_DIRECTORY")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("../.."));
    let dirs = env::var_os("FREEHANDS_BENCH_DIRS")
        .unwrap_or_else(|| root.join("bazel-bin/cpp_dist").into_os_string());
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
        let mut group = c.benchmark_group(name);
        for op in [
            "prompt", "startup", "eval", "inspect", "binding", "stack", "pop", "check", "read",
            "write", "count",
        ] {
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
            group.throughput(if matches!(op, "read" | "count") {
                Throughput::Bytes(65536)
            } else {
                Throughput::Elements(1)
            });
            group.bench_function(op,|b|{
                b.iter_custom(|iters|{
                    let mut live=None;
                    let mut elapsed=Duration::ZERO;
                    for i in 0..iters {
                        let code=template.replace('@',&i.to_string());
                        if op=="write" && written.exists(){fs::remove_file(&written).expect("remove prior output");}
                        if matches!(op,"startup"|"prompt"|"inspect"|"check") || !caps.persistent {
                            let start=Instant::now();
                            let mut p=spawn();
                            match op {
                                "prompt"=>assert!(matches!(p.call(Host::Prompt{protocol:VERSION}),Worker::Prompt{protocol:VERSION,..}), "invalid prompt reply"),
                                "startup"=>{p.init(false);},
                                "check"=>{p.init(true);assert!(matches!(p.call(Host::Check{code:code.as_str().into()}),Worker::Diagnostics{errors} if errors.is_empty()), "unexpected diagnostics");},
                                _=>{p.init(false);p.execute(action,&code,&output);}
                            }
                            elapsed+=start.elapsed();
                        } else {
                            // Bound checkpoint history; exclude setup and retirement from warm timings.
                            if i%128==0 {live=None;}
                            let p=live.get_or_insert_with(||{let mut p=spawn();p.init(false);p});
                            if matches!(op,"stack"|"pop"){p.execute(Action::Eval,&workloads["eval"].replace('@',"0"),&output);}
                            let start=Instant::now();
                            let depth=p.execute(action,&code,&output);
                            elapsed+=start.elapsed();
                            if op=="pop" {assert_eq!(depth,0,"pop restores depth");}
                        }
                        let expected=match op {
                            "eval"|"inspect"=> (10000+i).to_string(),
                            "read"=>"65536".into(),"count"=>"16384".into(),
                            "write"=>{assert_eq!(fs::read_to_string(&written).expect("read written fixture"),format!("10000-{i}"),"written content");continue;},
                            _=>continue
                        };
                        let actual=fs::read_to_string(&output).expect("read cell output");
                        assert!(actual.contains(&expected),"{op}: {actual}");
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
    c.final_summary();
}
