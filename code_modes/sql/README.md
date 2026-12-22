# SQL (DuckDB) — experimental

The Rust worker uses `duckdb-rs` and a private in-memory DuckDB connection. No server, shell or Python is involved. This plugin is separate from the standard and C++ distributions.

From the repo root with Freehands installed:

```sh
bazel build -c opt //code_modes/sql:plugin
freehands code_mode add sql bazel-bin/code_modes/sql/package
freehands code_mode check sql
freehands --tool sql
```

Registration points to the build output; it does not copy files. Rebuild after `bazel clean`. Use `freehands code_mode remove sql` to unregister. Restart an existing client after registration, then switch with `/code sql`.

## Example notebook

```sql
CREATE TEMP VIEW payments AS FROM read_csv('payments.csv');
DESCRIBE payments;
```

In another `eval` cell:

```sql
COPY (SELECT country FROM payments GROUP BY country ORDER BY count(*) DESC, country LIMIT 1)
TO 'answer.txt' (FORMAT CSV, HEADER false);
```

- `eval` keeps tables, views, variables and macros. `inspect` starts with an empty database; use it for independent reads only. Neither mode is a filesystem sandbox. Declare writes in `editing`.
- Each cell previews the last statement via Arrow (50 rows, 64 columns, 64 KiB). This is a display limit, not a query limit. Use SQL `LIMIT` to avoid scanning unnecessary data.
- Earlier statements and exports can survive a later error. A worker reset loses the in-memory database. There is no `pop`, shell execution or background job API.

## Development

Bazel and Cargo compile DuckDB from the source in the pinned `libduckdb-sys` crate. Both statically link core functions, JSON, Parquet and ICU. No DuckDB installation or shared library is required. Bazel caches the individual C++ compile actions. The `native` feature keeps the Cargo binary out of ordinary workspace builds.

```sh
bazel test -c opt //code_modes/sql:sql_test
# Alternatively, with a C++17 toolchain:
cargo nt -p freehands_sql --features native
```
