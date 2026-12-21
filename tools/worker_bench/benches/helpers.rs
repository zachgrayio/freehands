//! Run: cargo bench --manifest-path tools/worker_bench/Cargo.toml --bench helpers
//! Compare the original algorithms and the worker on identical warm data.
use criterion::{Criterion, criterion_group, criterion_main};
use freehands_code_mode::worker;
use std::{
    fs::{self, File},
    hint::black_box,
    io::{BufRead, BufReader, Read, Write},
    time::Duration,
};

fn old_range(path: &str, skip: usize) -> String {
    let mut r = BufReader::new(File::open(path).unwrap());
    for _ in 0..skip {
        r.skip_until(b'\n').unwrap();
    }
    let mut s = String::new();
    for _ in 0..30 {
        if r.read_line(&mut s).unwrap() == 0 {
            break;
        }
    }
    if !s.is_empty() && !s.ends_with('\n') {
        s.push('\n');
    }
    s
}

fn old_many(paths: &[String], mut out: impl Write) {
    for p in paths {
        writeln!(out, "--- {p} ---").unwrap();
        let text = worker::read_text(p).unwrap();
        out.write_all(text.as_bytes()).unwrap();
        if !text.ends_with('\n') {
            writeln!(out).unwrap();
        }
    }
}

fn helpers(c: &mut Criterion) {
    let source = include_str!("../../../code_modes/starlark/src/main.rs");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("source.rs").to_str().unwrap().to_owned();
    for size in [4096, 65536, 1048576, 10485760] {
        let mut s = source.repeat(size / source.len() + 1);
        s.truncate(s.floor_char_boundary(size));
        s.push_str("\nTARGET_ONLY aaa");
        let text = s.as_str();
        fs::write(&path, text).unwrap();
        macro_rules! time {
            ($name:expr,$body:expr) => {
                c.bench_function(&format!("{}/{}", $name, size), |b| {
                    b.iter(|| black_box($body))
                });
            };
        }
        for (kind, p) in [
            ("absent", "not_in_this_file"),
            ("unique", "TARGET_ONLY"),
            ("frequent", "let "),
            ("byte", "\n"),
            ("overlap", "aa"),
        ] {
            let old = || black_box(text).matches(black_box(p)).count() as i64;
            let new = || worker::count_matches(black_box(text), black_box(p)).unwrap();
            assert_eq!(new(), old());
            time!(format!("count_{kind}/std"), old());
            time!(format!("count_{kind}/worker"), new());
        }
        time!(
            "position/std",
            (black_box(text).matches('\n').count(), text.rfind('\n'))
        );
        time!(
            "position/memchr",
            (
                memchr::memchr_iter(b'\n', black_box(text.as_bytes())).count(),
                memchr::memrchr(b'\n', text.as_bytes())
            )
        );
        time!("utf8/std", std::str::from_utf8(black_box(text.as_bytes())));
        time!(
            "utf8/simd",
            simdutf8::basic::from_utf8(black_box(text.as_bytes()))
        );
        let pattern = "TARGET_ONLY";
        let old = || {
            let text = black_box(text);
            let i = text.find(pattern).unwrap();
            assert!(!text[i + 1..].contains(pattern));
            let mut t = String::with_capacity(text.len() - pattern.len() + 1);
            t.push_str(&text[..i]);
            t.push('x');
            t.push_str(&text[i + pattern.len()..]);
            t
        };
        let new = || worker::replace_once(black_box(text), pattern, "x").unwrap();
        assert_eq!(old(), new());
        time!("replace/std", old());
        time!("replace/worker", new());
        time!("replace/clone", {
            let mut t = black_box(text).to_owned();
            let i = t.find(pattern).unwrap();
            assert!(!t[i + 1..].contains(pattern));
            t.replace_range(i..i + pattern.len(), "x");
            t
        });
        if size <= 4 * 1024 * 1024 {
            time!("capture/copy", {
                let mut v = Vec::new();
                black_box(text.as_bytes())
                    .take(4194305)
                    .read_to_end(&mut v)
                    .unwrap();
                String::from_utf8_lossy(&v).into_owned()
            });
            time!(
                "capture/worker",
                worker::capture_pipe(black_box(text.as_bytes())).unwrap()
            );
        }
        let old_preview = || {
            format!(
                "str = {:?}",
                black_box(text).chars().take(120).collect::<String>()
            )
        };
        let new_preview = || {
            let s = black_box(text);
            let end = s.char_indices().nth(120).map_or(s.len(), |(i, _)| i);
            format!("str = {:?}", &s[..end])
        };
        assert_eq!(old_preview(), new_preview());
        time!("preview/collect", old_preview());
        time!("preview/slice", new_preview());
        let skip = text.lines().count() / 2;
        let range = || worker::read_lines(&path, skip as i32 + 1, 30).unwrap();
        assert_eq!(range(), old_range(&path, skip));
        time!("lines/std", old_range(&path, skip));
        time!("lines/worker", range());
        let paths = vec![path.clone(); 4];
        let mut output = Vec::new();
        let mut expected = Vec::new();
        old_many(&paths, &mut expected);
        worker::read_many(&paths, &mut output).unwrap();
        assert_eq!(output, expected);
        time!("many/std", {
            output.clear();
            old_many(&paths, &mut output);
            black_box(&output);
        });
        time!("many/worker", {
            output.clear();
            worker::read_many(&paths, &mut output).unwrap();
            black_box(&output);
        });
    }
}
criterion_group! {
    name = benches;
    config = Criterion::default()
        .sample_size(10)
        .warm_up_time(Duration::from_millis(30))
        .measurement_time(Duration::from_millis(100))
        .nresamples(1000);
    targets = helpers
}
criterion_main!(benches);
