# SQL (DuckDB)

SQL ships with every standard [Cargo or Bazel build](../../README.md#getting-started). Run `freehands --tool sql` or switch between turns with `/code sql`. No registration, database server or DuckDB installation is required.

The Rust worker uses `duckdb-rs` and a private in-memory DuckDB connection.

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

Bazel and Cargo compile DuckDB from the source in the pinned `libduckdb-sys` crate. Both statically link core functions, JSON, Parquet and ICU. No DuckDB installation or shared library is required. Bazel caches the individual C++ compile actions.

```sh
bazel test -c opt //code_modes/sql:sql_test
# Alternatively, with a C++17 toolchain:
cargo nt -p freehands_sql
```
