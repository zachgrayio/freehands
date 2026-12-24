# SQL (DuckDB)

SQL ships with every [Freehands build](../../docs/getting-started.md#install). Run `freehands --tool sql` or switch between turns with `/code sql`. No database server or external DuckDB installation is required.

## Try it

```sh
bazel run //:freehands -- --tool sql
```

Open **Code** (`/code`), paste [validate.sql](validate.sql), and press **Ctrl+Enter**. The fixture creates a temporary table, a variable and a macro with no input files. **Alt+End** jumps to row 10,003 on page 1,668. In a second cell, run `SELECT max(amount) FROM demo_orders;` to verify the table persists (`100020`).

## Architecture

```mermaid
flowchart LR
    User[Code editor] -->|Run cell| Host[Freehands]
    Agent[Agent] --> Host
    Host -->|eval| Live[Persistent DuckDB worker]
    Host -->|inspect| Fresh[Single-use DuckDB worker]
    User -->|Draft| Check[Isolated DuckDB parser]
    Live -->|Catalog snapshot| Env[Environment pane]
    Live -->|Arrow batches| Results[Result stream]
    Results -->|Bounded text| History[Agent and history]
    Results -->|Structured rows| Grid[Live worksheet]
```

[main.rs](main.rs) implements the [worker protocol](../../docs/code-mode-protocol.md) with `duckdb-rs` (see [prompt.txt](prompt.txt) for agent instructions). You and the agent share one in-memory database for live `eval` cells; `inspect` calls and syntax draft checks run isolated and never see its tables.

DuckDB runs with a locked 512 MB memory limit, up to four threads (one for draft checks), and disk spilling disabled so temporary files never land in the workspace. If a transaction aborts, **Environment** keeps the last readable catalog until you run `ROLLBACK;`.

## Live results

Run a cell with **Ctrl+Enter** in **Code** (`/code`). DuckDB syntax-checks drafts via `json_serialize_sql` without executing them.

- **Browse and sort:** Use **▲ ▼** / **◀ ▶** (or **Alt+arrows**, **Alt+Home/End**) to page rows and columns; click a column heading to cycle ascending, descending, and original order (nulls stay last).
- **Export CSV:** Click **CSV** or press **Alt+E** to save cached rows in the current sort order to Downloads (or home). Paging, sorting and exporting read the temporary row cache without rerunning SQL.
- **Limits:** The live cache holds up to 16 MiB of encoded rows, 500,000 fields, 64 columns and 64 KiB per field (**CSV preview** marks a truncated cache; use `COPY (SELECT …) TO 'results.csv' (FORMAT CSV, HEADER true);` for full exports). Each text preview caps at 50 rows and 64 columns within 64 KiB per cell.
- **History & schema:** **F6** opens text history; click **Environment** to toggle the filterable pane (tables, views, variables and macros). Use `DESCRIBE name;` for full schemas.

## Example notebook

```sql
CREATE TEMP VIEW payments AS FROM read_csv('payments.csv');
DESCRIBE payments;
SELECT country, count(*) AS n FROM payments GROUP BY country ORDER BY n DESC LIMIT 5;
```

The agent and text history receive previews for every result-producing statement in source order, while the worksheet pages, sorts and exports the final result set. A later `eval` can reuse the view:

```sql
COPY (SELECT country FROM payments GROUP BY country ORDER BY count(*) DESC, country LIMIT 1)
TO 'answer.txt' (FORMAT CSV, HEADER false);
```

DuckDB parses the whole cell first and stops at the first execution error (earlier statements and exports can survive). Declare file writes in `editing`; SQL is not a filesystem sandbox, and there is no `pop`, shell execution or managed job API.

## Development

Bazel compiles DuckDB statically from the pinned `libduckdb-sys` crate (with core functions, JSON, Parquet, ICU, and [duckdb_batch.patch](../../bazel/duckdb_batch.patch) for multi-statement results):

```sh
bazel test //code_modes/sql:sql_test
```
