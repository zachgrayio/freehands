//! Notebook search uses ripgrep's walker, regex engine and line searcher. No
//! workspace executable, shell, or external installation is involved.
use grep_regex::RegexMatcherBuilder;
use grep_searcher::{BinaryDetection, SearcherBuilder, sinks::Lossy};
use ignore::{WalkBuilder, WalkState};
use std::{sync::Mutex, thread};

fn search(request: &[u8], emit: impl Fn(&str) + Sync) -> anyhow::Result<()> {
    let (limit, pattern, paths): (usize, String, Vec<String>) = serde_json::from_slice(request)?;
    let matcher = RegexMatcherBuilder::new()
        .multi_line(true)
        .line_terminator(Some(b'\n'))
        .build(&pattern)?;
    let mut paths = paths.iter();
    let Some(first) = paths.next() else {
        return Ok(());
    };
    let mut walk = WalkBuilder::new(first);
    for path in paths {
        walk.add(path);
    }
    // Source archives often keep .gitignore but not .git. Avoid following
    // symlinks or opening special files, even when explicitly requested.
    walk.require_git(false)
        .threads(thread::available_parallelism().map_or(1, |n| n.get().min(8)))
        .filter_entry(|entry| {
            entry.depth() == 0
                || !matches!(
                    entry.file_name().to_str(),
                    Some("node_modules" | "target" | "__pycache__")
                )
        });
    // Serialize complete lines and enforce one limit across all roots/workers.
    let hits = Mutex::new(0);
    walk.build_parallel().run(|| {
        let mut searcher = SearcherBuilder::new()
            .binary_detection(BinaryDetection::quit(0))
            .line_number(true)
            .build();
        let matcher = matcher.clone();
        let hits = &hits;
        let emit = &emit;
        Box::new(move |entry| {
            let entry = match entry {
                Ok(entry) if entry.file_type().is_some_and(|t| t.is_file()) => entry,
                Ok(_) => return WalkState::Continue,
                Err(err) => {
                    emit(&format!("{err}\n"));
                    return WalkState::Continue;
                }
            };
            let path = entry.path();
            let mut state = WalkState::Continue;
            let result = searcher.search_path(
                &matcher,
                path,
                Lossy(|number, line| {
                    let mut n = hits.lock().expect("search output lock poisoned");
                    if *n >= limit {
                        if *n == limit {
                            emit(&format!("[search limited to {limit} matches]\n"));
                            *n += 1;
                        }
                        state = WalkState::Quit;
                        return Ok(false);
                    }
                    *n += 1;
                    emit(&format!(
                        "{}:{number}:{}\n",
                        path.display(),
                        line.trim_end_matches(['\r', '\n'])
                    ));
                    Ok(true)
                }),
            );
            if let Err(err) = result {
                emit(&format!("{}: {err}\n", path.display()));
            }
            state
        })
    });
    Ok(())
}

// Called synchronously from freehands_search in ocaml/redirect.c. The callback
// only writes the supplied bytes to C stdout; it never retains the pointer.
#[unsafe(no_mangle)]
unsafe extern "C" fn freehands_rg(
    data: *const u8,
    len: usize,
    output: extern "C" fn(*const u8, usize),
) -> i32 {
    let emit = |s: &str| output(s.as_ptr(), s.len());
    // SAFETY: the OCaml primitive holds the runtime lock, keeping the input
    // string alive and stationary. No reference escapes this call.
    let request = unsafe { std::slice::from_raw_parts(data, len) };
    match search(request, emit) {
        Ok(()) => 1,
        Err(err) => {
            emit(&format!("search: {err}\n"));
            0
        }
    }
}
