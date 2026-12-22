# SQL (DuckDB)

SQL ships with every [Bazel build](../../README.md#getting-started). Run `freehands --tool sql` or switch between turns with `/code sql`. No registration, database server or DuckDB installation is required.

## Try it

```sh
bazel run //:freehands -- --tool sql
```

Open **Code** (`/code`), paste [validate.sql](validate.sql), and press **Ctrl+Enter**. The fixture creates a temporary table, a variable and a macro. It needs no input files. **Alt+End** takes you to row 10,003 on page 1,668. In a second cell, run `SELECT max(amount) FROM demo_orders;` to check that the table is still available. Expect `100020`.

## What runs where

```mermaid
flowchart LR
    User[Code editor] -->|Run cell| Host[Freehands]
    Agent[Agent] --> Host
    Host -->|eval| Live[Persistent DuckDB worker]
    Host -->|inspect| Fresh[Single-use DuckDB worker]
    User -->|Draft| Check[Isolated DuckDB parser]
    Check -->|Syntax diagnostics| User
    Live -->|Catalog snapshot| Env[Environment pane]
    Live -->|Arrow batches| Results[Result stream]
    Results -->|Bounded text| History[Agent and history]
    Fresh -->|Bounded text| History
    Results -->|Structured rows| Grid[Live worksheet]
```

[main.rs](main.rs) implements the [worker protocol](../../docs/code-mode-protocol.md) with `duckdb-rs`. You and the agent share one in-memory database for live cells. Inspections and draft checks never see its tables. Draft checks pass the source as a parameter to DuckDB's `json_serialize_sql`; they do not prepare or execute the draft. See [prompt.txt](prompt.txt) for the agent instructions.

DuckDB uses a 512 MB memory limit and up to four threads (one for draft checks). Disk spilling is disabled so temporary query data cannot land in the workspace. A large query may fail instead of spilling. Configuration is locked, including `memory_limit`, `threads` and `temp_directory`; use smaller inputs or process data in batches. SQL variables are still available. If a transaction aborts, **Environment** retains the last readable catalog until you run `ROLLBACK;`.

## From a query to a table

```mermaid
sequenceDiagram
    participant Host as Freehands
    participant DB as SQL worker
    participant Cache as Temporary row cache
    participant UI as Code worksheet
    Host->>DB: Execute cell once
    loop Statements in source order
        DB->>DB: Stream Arrow batches into bounded text previews
        DB->>Cache: Replace the grid cache for each result set
    end
    DB-->>Host: Text previews, latest grid and bindings
    Host-->>UI: Publish live cell
    UI->>Cache: Read rows for paging, sorting or CSV
    Cache-->>UI: Original values, without rerunning SQL
```

The [shared grid](../../src/bin/freehands/ui/inspector/notebook/grid.rs) uses Ratatui's `Table` in both frontends. Column widths follow the widest cached value or header, not the current page. The host removes the temporary cache when the last live cell reference is dropped. Saved history contains text, not the cache.

## Live results

Open **Code** (`/code`) and run a cell with **Ctrl+Enter**. DuckDB syntax-checks the draft without running it or resolving names. A valid draft can still fail at execution time, for example if a table is missing.

- Click **▲ ▼** to page six rows at a time or **◀ ▶** to move across columns. **Alt+arrows** operate the lowest visible table. **Alt+Home/End** jump to its first or last page.
- Click a column heading to cycle through ascending, descending and original order. Numeric columns sort numerically. Nulls stay last when sorting.
- Click **CSV** or press **Alt+E** to save all cached rows in the current sort order to Downloads (or your home directory). Quoted empty strings and unquoted nulls are distinct. Treat exported text as data, especially when opening it in spreadsheets.
- The count covers the entire last result set. Page numbers cover the rows retained for browsing. The live cache is limited to 16 MiB of encoded rows, 500,000 fields, 64 columns, and 64 KiB per field. **CSV preview** means the export is incomplete. For the full dataset use `COPY (SELECT …) TO 'results.csv' (FORMAT CSV, HEADER true);`.

Paging, sorting and exporting never rerun SQL. **F6** opens text history. An ellipsis marks a clipped display value.

**F7** toggles the filterable Environment pane. Tables and views show their schema and up to six column names and types. Variables show their current value and type. Macros appear under Functions. Use `DESCRIBE payments;` for the complete schema.

## Example notebook

```sql
CREATE TEMP VIEW payments AS FROM read_csv('payments.csv');
DESCRIBE payments;
SELECT country, count(*) AS n FROM payments GROUP BY country ORDER BY n DESC LIMIT 5;
```

In a Bazel build, the agent and text history see both results, labeled by statement number. The worksheet pages, sorts and exports the last result set. A later `eval` can reuse the view:

```sql
COPY (SELECT country FROM payments GROUP BY country ORDER BY count(*) DESC, country LIMIT 1)
TO 'answer.txt' (FORMAT CSV, HEADER false);
```

- `eval` keeps tables, views, variables and macros. `inspect` starts with an empty database; use it for independent reads only. Neither mode is a filesystem sandbox. Declare writes in `editing`.
- Each result previews up to 50 rows and 64 columns. All previews share 64 KiB per cell. Use SQL `LIMIT` to avoid scanning unnecessary data.
- DuckDB parses the whole cell first, then stops at the first execution error. Earlier statements and exports can survive a later error. A worker reset loses the in-memory database. There is no `pop`, shell execution or background job API.

## Development

The [Bazel patch](../../bazel/duckdb_batch.patch) exposes DuckDB's parsed statements and result kinds through `duckdb-rs`. Unpatched Cargo builds preview only the final statement.

Bazel compiles DuckDB from the source in the pinned `libduckdb-sys` crate. It statically links core functions, JSON, Parquet and ICU. No DuckDB installation or shared library is required. Bazel caches the individual C++ compile actions.

```sh
bazel test -c opt //code_modes/sql:sql_test
```
