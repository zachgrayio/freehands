//! Paired host-level turns. The only treatment is the runner's inspection scope.
use criterion::Criterion;
use freehands::shell::{Cell, InspectionStats, Local, Runner, ToolMode};
use futures_util::{StreamExt, stream};
use std::{
    env, fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

const LANES: usize = 4;

#[derive(Clone, Copy)]
struct Case {
    name: &'static str,
    width: usize,
    waves: usize,
}

struct Sample {
    wall: Duration,
    setup: Duration,
    requests: Duration,
    cleanup: Duration,
    stats: InspectionStats,
    verified: usize,
}

struct Fixture {
    mode: ToolMode,
    expr: String,
}

impl Fixture {
    async fn wave(
        &self,
        runner: &Local,
        cancel: &CancellationToken,
        dir: &Path,
        wave: usize,
        width: usize,
    ) {
        stream::iter(0..width)
            .for_each_concurrent(runner.max_concurrency(), |i| async move {
                let id = wave * width + i;
                let code = self.expr.replace('@', &id.to_string());
                let json = serde_json::json!({"action":"inspect", "code":code});
                let args = Cell::decode_for(&json.to_string(), self.mode).expect("invalid fixture");
                let output = dir.join(format!("{id}.txt"));
                let (reply, status) = runner
                    .execute(&args, dir, dir, &output, cancel)
                    .await
                    .expect("inspection failed");
                assert_eq!(status, 0, "{reply}");
                assert!(reply.contains(&(10000 + id).to_string()), "{code}: {reply}");
            })
            .await;
    }

    async fn trial(&self, case: Case, pooled: bool) -> Sample {
        let mut runner = Local::new(LANES);
        let cancel = CancellationToken::new();
        let tmp = tempfile::tempdir().expect("new trial directory");
        let dir = tmp.path();
        let start = Instant::now();
        // Prepared cases model a previous inspection batch. Time the real
        // startup barrier separately; no timer simulates model inference.
        if pooled && !matches!(case.name, "unused" | "immediate") {
            runner
                .prepare_inspections(self.mode, dir, dir, case.width.max(1), &cancel)
                .await;
        }
        let mut setup = Duration::ZERO;
        let mut requests = Duration::ZERO;
        let mut verified = 0;
        for wave in 0..case.waves {
            if !matches!(case.name, "immediate" | "cancel") {
                let wait = Instant::now();
                runner.wait_for_inspectors().await;
                setup += wait.elapsed();
            }
            if case.width != 0 {
                let request = Instant::now();
                if case.name == "mixed" {
                    let code = self.expr.replace('@', &(100 + wave).to_string());
                    let json = serde_json::json!({"action":"eval", "code":code});
                    let args =
                        Cell::decode_for(&json.to_string(), self.mode).expect("eval fixture");
                    let (reply, status) = runner
                        .execute(&args, dir, dir, &dir.join(format!("eval-{wave}")), &cancel)
                        .await
                        .expect("eval failed");
                    assert_eq!(status, 0, "{reply}");
                    assert!(reply.contains(&(10100 + wave).to_string()), "{reply}");
                }
                self.wave(&runner, &cancel, dir, wave, case.width).await;
                requests += request.elapsed();
                verified += case.width;
                if pooled {
                    runner
                        .prepare_inspections(self.mode, dir, dir, case.width, &cancel)
                        .await;
                }
            } else if case.name == "cancel" {
                cancel.cancel();
            }
        }
        let stats = runner.inspection_stats();
        let end = Instant::now();
        runner.finish_turn().await.expect("runner cleanup");
        let wall = start.elapsed();
        let cleanup = end.elapsed();
        assert_eq!(
            stats.launched > 0,
            pooled && case.name != "unused",
            "unexpected pool policy"
        );
        if pooled && case.name != "immediate" {
            assert_eq!(
                stats.ready,
                case.width.min(LANES) * case.waves,
                "unexpected cold fallback"
            );
        }
        Sample {
            wall,
            setup,
            requests,
            cleanup,
            stats,
            verified,
        }
    }
}

fn root() -> PathBuf {
    env::var_os("BUILD_WORKSPACE_DIRECTORY")
        .map(PathBuf::from)
        .or_else(|| env::var_os("CARGO_MANIFEST_DIR").map(|dir| PathBuf::from(dir).join("../..")))
        .unwrap_or_else(|| env::current_dir().expect("workspace directory"))
}

fn main() {
    let dist = env::var_os("FREEHANDS_INSPECTOR_DIST")
        .map(PathBuf::from)
        .unwrap_or_else(|| root().join("bazel-bin/src/bin/full"));
    // The host re-execs itself on Unix. Replace the benchmark process with
    // the actual supervisor, preserving its PID, process group and pipes.
    #[cfg(unix)]
    if matches!(
        env::args().nth(1).as_deref(),
        Some("--internal-worker" | "--internal-probe")
    ) {
        use std::os::unix::process::CommandExt;
        panic!(
            "supervisor exec: {}",
            std::process::Command::new(dist.join("freehands"))
                .args(env::args_os().skip(1))
                .exec()
        );
    }
    let runtime = tokio::runtime::Runtime::new().expect("Tokio runtime");
    let trials = env::var("INSPECTOR_TRIALS")
        .ok()
        .map(|s| s.parse::<usize>().expect("INSPECTOR_TRIALS"));
    let mut criterion = trials.is_none().then(|| {
        Criterion::default()
            .without_plots()
            .sample_size(10)
            .warm_up_time(Duration::from_millis(100))
            .measurement_time(Duration::from_secs(1))
            .configure_from_args()
    });
    if trials.is_some() {
        println!(
            "sample,mode,case,trial,pooled,wall_ms,active_ms,request_ms,cleanup_ms,verified_inspections,launched,ready,pending"
        );
    }
    let mut found = false;
    for mode in ToolMode::installed(&dist) {
        let name = mode.name();
        let path = root().join("code_modes").join(name).join("benchmarks.json");
        if !path.is_file() {
            continue;
        }
        runtime
            .block_on(mode.register(&dist))
            .expect("register provider");
        if !mode.prewarm_inspect() {
            continue;
        }
        found = true;
        let workloads: std::collections::BTreeMap<String, String> =
            serde_json::from_slice(&fs::read(path).expect("read workloads"))
                .expect("parse workloads");
        let fixture = Fixture {
            mode,
            expr: workloads["eval"].clone(),
        };
        if let Ok(seconds) = env::var("INSPECTOR_SECONDS") {
            let duration = Duration::from_secs(seconds.parse().expect("INSPECTOR_SECONDS"));
            for pooled in [false, true] {
                let mut runner = Local::new(LANES);
                let dir = tempfile::tempdir().expect("temp directory");
                let cancel = CancellationToken::new();
                let start = Instant::now();
                let completed = runtime.block_on(async {
                    let mut waves = 0;
                    while start.elapsed() < duration {
                        fixture
                            .wave(&runner, &cancel, dir.path(), waves, LANES)
                            .await;
                        if pooled {
                            runner
                                .prepare_inspections(mode, dir.path(), dir.path(), LANES, &cancel)
                                .await;
                        }
                        waves += 1;
                    }
                    runner.finish_turn().await.expect("cleanup");
                    waves * LANES
                });
                let wall = start.elapsed().as_secs_f64();
                println!(
                    "{name} pooled={pooled} verified={completed} elapsed_s={wall:.3} inspections/s={:.2}",
                    completed as f64 / wall
                );
            }
            continue;
        }
        for (label, width, waves) in [
            ("immediate", 1, 1),
            ("single", 1, 1),
            ("parallel2", 2, 1),
            ("parallel4", 4, 1),
            ("burst8", 8, 1),
            ("repeat2", 2, 3),
            ("repeat4", 4, 3),
            ("mixed", 2, 3),
            ("unused", 0, 1),
            ("cancel", 0, 1),
        ] {
            let case = Case {
                name: label,
                width,
                waves,
            };
            let run = |pooled| runtime.block_on(fixture.trial(case, pooled));
            if let Some(c) = &mut criterion {
                let mut group = c.benchmark_group(format!("{name}/{label}"));
                group.sampling_mode(criterion::SamplingMode::Flat);
                for (tag, pooled) in [("cold", false), ("pool", true)] {
                    group.bench_function(tag, |b| {
                        b.iter_custom(|n| {
                            (0..n)
                                .map(|_| {
                                    let s = run(pooled);
                                    s.wall - s.setup
                                })
                                .sum()
                        })
                    });
                }
            } else if let Some(n) = trials {
                for i in 0..n {
                    for pooled in [i % 2 == 1, i % 2 == 0] {
                        let s = run(pooled);
                        let ms = |d: Duration| d.as_secs_f64() * 1000.;
                        println!(
                            "trial,{name},{label},{i},{pooled},{:.3},{:.3},{:.3},{:.3},{},{},{},{}",
                            ms(s.wall),
                            ms(s.wall - s.setup),
                            ms(s.requests),
                            ms(s.cleanup),
                            s.verified,
                            s.stats.launched,
                            s.stats.ready,
                            s.stats.pending
                        );
                    }
                }
            }
        }
    }
    assert!(
        found,
        "Build //src/bin/full:freehands first; no prewarming providers found in {}",
        dist.display()
    );
    if let Some(c) = criterion {
        c.final_summary();
    }
}
