# Python notebook

Switch with `/code python` and approve the [mise install](../../../docs/optional-code-modes-mise.md), or use:

```sh
freehands code_mode install python
freehands --tool python
```

Python is optional. To let the model choose it alongside SQL and other tools, enable `python` under `auto_providers` in `/settings`. Like other workers it runs **as your user, without a sandbox**.

## Try it

Run this cell, then use `df` in another cell or ask the model to continue the analysis:

```python
df = pl.DataFrame({"route": ["/", "/api", "/"], "ms": [32, 110, 54]})
df.group_by("route").agg(pl.col("ms").mean()).sort("ms", descending=True)
```

```python
np.column_stack([df["ms"], df["ms"] / df["ms"].max()])
```

`pl` (Polars) and `np` (NumPy) load on first attribute access. The last non-`None` expression is printed. A DataFrame or 2-D array also opens a [worksheet table](../../../docs/code-modes.md#inline-notebook) with a bounded preview and row cache for browsing, sorting and CSV export. The table is a snapshot, not a connection to SQL. Use `df.write_parquet(...)` or `df.write_csv(...)` to export a complete result.

`eval` keeps names across turns, including functions and imports. Top-level `await` is supported. `stack` lists successful cells. `pop` and failed cells restore previous **bindings** without replay. They don't undo in-place mutations, module state, files or processes. Replacing a large array can keep its old value alive in history. Reset the notebook to release the interpreter. `inspect` uses a disposable worker with the prelude but no live bindings.

The [prelude](prelude.py) also provides `Path`, `json`, `re`, `csv`, `math`, `statistics`, `collections`, `Counter`, `defaultdict`, `itertools`, `os` and `sys`. Use native helpers directly or through `fh`:

```python
read_many(["Cargo.toml", "src/lib.rs"])
parallel([["git", "status", "--short"], ["rg", "-nF", "RetryPolicy", "src"]])
result = run("git", ["diff", "--stat"])
print(result.stdout)
```

`read`, `read_lines` and `write` raise Python `OSError` subclasses such as `FileNotFoundError` for filesystem errors. `read_many` prints per-file errors and continues.

See [prompt.txt](prompt.txt) for `read`, `read_lines`, `write`, `replace_once`, `count_matches` and `parallel_capture`, and [jobs.txt](jobs.txt) for `spawn`, `poll`, `wait` and `cancel`.

## Runtime and development

Bazel ships [worker.py](worker.py), its Python support files, the platform-specific PyO3 extension and install definitions. [native.rs](native.rs) duplicates the protocol pipes before cell I/O is redirected, handles [v1](../../../docs/code-mode-protocol.md) frames and calls the [shared Rust helpers](../../protocol/src/worker.rs). Python owns parsing, evaluation, binding history and [table conversion](tables.py).

On approval mise installs locked CPython 3.13. Its pip installs only hash-locked binary wheels from [requirements.txt](requirements.txt) in a fresh private venv. Normal runs use that interpreter directly in isolated mode (`-I`); they don't search the workspace for imports or run installers. No Rust toolchain, uv, Ruff or ty is needed by users. Close sessions using Python before running `code_mode remove python`. This removes the registration and its managed venv under `$FREEHANDS_HOME/runtimes/`, not the shared mise interpreter or worker source.

From the repository root:

```sh
bazel test //code_modes/optional/python:worker_test
bazel test //tests:protocol --test_arg=python_notebook
bazel build //src/bin:optional_code_modes
```

Bazel tests use Python 3.13 wheels. The offline integration test uses the exact CPython build from `mise.lock`. For developer checks and a second run, from this directory:

```sh
uv sync --locked --python 3.13
uv run --locked ruff format --check .
uv run --locked ruff check .
uv run --locked ty check .
uv run --locked python worker_test.py ../../../bazel-bin/src/bin/optional_code_modes/python
```

After changing dependencies, run `uv lock` and `uv export --no-dev --no-emit-project --format requirements.txt --output-file requirements.txt`. Update `mise.toml` and run `mise lock --platform linux-x64,macos-arm64,windows-x64` for interpreter changes.
