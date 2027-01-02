# Freehands in Blood

This branch switches `//:freehands` and the `rules_pkg` release archive to the Blood host (`blood/`). The original Rust host (`//src/bin:freehands-rust`) remains in the repository as a test and benchmark reference.

## Build, run and test

```sh
bazel run //:freehands                      # terminal chat
bazel run //:freehands -- --gui             # native desktop window
bazel test //blood:test                     # Blood unit, GPU bridge & archive tests
bazel test //tests:blood_acp //tests:blood_state //tests:blood_mcp //tests:blood_protocol //tests:blood_peer_stress
bazel build -c opt //tools/distribution:archive
bazel run -c opt //tools/distribution:package -- --check
```

Use `--home DIR` for an isolated profile when comparing against the Rust reference. On Linux, native desktop builds require development packages for XCB, Wayland, xkbcommon, Fontconfig and FreeType, plus the HarfBuzz runtime and a Vulkan driver; Bazel supplies `wgpu-native` and HarfBuzz headers.

### Release builds

`bazel build -c opt //blood:host` builds just the application. The packaged notebook
(`//blood:worker`) and the host are separate actions that share `//blood:compiler`.
In both configurations the build-time compiler uses `--release --opt 1` to balance
bootstrap cost against compile speed. This does not change its outputs: the host and
notebook still use `--dev` for development and full `--release` for distribution.
LLVM builds let Blood choose parallelism from available CPUs and memory; development
host and notebook builds and tests keep the four-job limit.

To measure a source change, add `--profile=blood.json.gz` to the build and open
the trace in Perfetto. Check whether the compiler or worker was rebuilt before
attributing the whole critical path to `//blood:host`. The host action
includes loading, checking, parallel LLVM compilation and linking, not just the link.

## Architecture & ergonomics

- **Single-language host + stdlib packages:** `MODULE.bazel` pins a Blood compiler fork and release seed. The host, TUI, desktop shell, session storage, Git object reader/writer, `bgrep` search engine and Blood code-mode REPL all build from one toolchain without Cargo crate sprawl (~43.1k physical lines vs ~72.7k in Rust `src/` + `gui/`).
- **Peering protocol:** [`pkg/rkyv`](https://github.com/zachgrayio/blood/pull/16) implements the checked little-endian 32-bit string and vector subset in pure Blood. Freehands owns the protocol-2 envelope, routing, privacy, admission and writer fencing. `//blood:test` exercises both packages, the Rust-generated archive fixtures and cross-host exchanges. The [native availability query](https://github.com/zachgrayio/iceoryx2/pull/2) distinguishes static-only services from live ones; absence of backing alone never authorizes cleanup.
- **Minimal native FFI boundary:** TLS uses `rustls-ffi` (`pkg/rustls`), cross-process peering uses [`pkg/iceoryx2`](https://github.com/zachgrayio/blood/pull/17) over the same native revision as Rust peers, and Linux GPU rendering links static `wgpu-native`.
- **Shared TUI / GPU UI:** Terminal and desktop share one `tui.View` cell grid, session dispatcher, worksheets and keyboard handlers; the desktop wraps that grid in a native Blood `ui` scene for the workspace sidebar, tabs, theme menu and settings rather than spawning a PTY.
- **0.2.0 notebooks:** Use `/code python` to approve the optional CPython notebook with locked NumPy and Polars wheels. The built-in Blood prelude accepts literal arrays with `read_many`, `fh.run` and `fh.parallel_capture`. See the [code mode guide](../docs/code-modes.md).
- **Desktop session filter:** [Click, select and edit in the sidebar](../docs/images/blood/filter-focus.png). The steady caret and focus outline are visible before typing; no animation timer is needed.
- **Bundled workers:** `//blood:freehands` and the release archive bundle all seven code modes (Bash, Blood, C++, JavaScript, OCaml, Starlark, SQL) using the same `rules_pkg` layout (`pkg_tar` on Linux/macOS, `pkg_zip` on Windows).

### Live workspace changes

A long interactive command has a replaceable file preview under its running cell. The watcher coalesces changes in 90 ms windows. It uses an isolated, disposable Git index and never publishes commits or undo actions. Only final command verification can do that. Parallel reads and undeclared peered reads have no live preview.

A stale declared write is still refused. For an overlapping peer change, the model may also see up to 4 KiB of **untrusted** modified-text hunks since the last verified command in this turn. The preview is all-or-nothing and limited to exact file declarations. Missing boundaries, a Git transition, large patches or read failures leave the refusal intact without a patch.

### F5 diagnostics

From chat, press **F5** to see the latest 32 KiB of host stdout and stderr across tabs, including native library and graphics-driver writes. The badge and open view update as output arrives. Peering, snapshot and turn errors appear here too, along with the current chat’s skipped Auto providers. **End** follows the latest messages; **F5** or **Esc** closes the view. Reports can contain private paths. Copying is explicit and **Submit Issue** opens a blank form.

This capture is in memory only. The renderer and clipboard use a separate terminal output handle. Normal notebook output stays in its cell. Headless commands, worker protocols and ACP keep their original streams.

### Differences from the Rust reference

- **Default theme:** Phosphor Red (`phosphor-red`) is the Blood default; saved `theme` settings in `config.json` take precedence.
- **Embedded search:** `freehands rg` dispatches to Blood `bgrep` instead of `ripgrep`; see [native Blood search & helpers](../docs/native-blood.md) for documented regex/flag differences.
- **Desktop chrome:** Uses Blood's native `ui` scene + `tui.gpu` cell grid rather than `zgui` native widgets.

## Performance & UI comparisons

- **[Live agent memory](../evals/host-benchmarks.md#live-agent-memory-linux-b59b00a):** 200 tool calls, high-entropy output and large SELF transcripts
- **Build, startup, CPU & memory (27 workloads):** [evals/host-benchmarks.md](../evals/host-benchmarks.md)
- **Terminal parity atlas, desktop captures & PTY input latency:** [tools/viewport-probe/README.md](../tools/viewport-probe/README.md)
- **Blood worker text helpers & `bgrep` benchmarks:** [docs/native-blood.md](../docs/native-blood.md)

## Shared test coverage

Run `bazel test //... --nocache_test_results --flaky_test_attempts=1`. Rust unit suites continue to run in full; the shared executable suites below also target the Blood host directly (see [tests/BUILD.bazel](../tests/BUILD.bazel)):

| Suite | Coverage against Blood |
| --- | --- |
| `//blood:test` | Blood unit tests, `pkg/rustls` & `pkg/tui/gpu` tests, desktop link check, and packaged 7-worker + `exec` archive smoke test |
| `//tests:blood_acp`, `//tests:blood_mcp` | Full ACP and MCP suites (stdio + Streamable HTTP, cancellation, reconnect, compaction, stored memory, edits, notebooks) |
| `//tests:blood_peer_stress` | Shared multi-process IPC stress harness (12-peer coordination, rollover capacity, restarts) |
| `//tests:blood_protocol` | Shared terminal, CLI, worker lifecycle, steering and process-tree fixture tests |
| `//tests:blood_state` | Shared CLI state, credentials and session management tests (in-process Rust unit tests are ported to `blood/*_tests.blood`) |
