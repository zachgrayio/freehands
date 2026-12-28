# Optional code modes, provider registry & mise

**The seven bundled modes need no mise or extra setup.** Freehands also ships three optional modes—[Python](../code_modes/optional/python/README.md) (NumPy and Polars), [Babashka](../code_modes/optional/babashka/README.md) (Clojure) and [nbb](../code_modes/optional/nbb/README.md) (ClojureScript)—and lets you register your own third-party workers without rebuilding Freehands.

> **Trust boundary:** Workers run as your user without a sandbox, and approving a mise install downloads locked tools and runs the worker handshake as your user. Review any third-party worker, launcher, and locks (including Python's `requirements.txt`) first, and keep providers outside workspaces the agent edits.

---

## How the provider registry works

Freehands discovers providers from fixed installation and home directories—**never** from the project workspace. Listing providers (`freehands code_mode list`) and opening `/settings` read manifests without running workers. Session startup can launch selected workers to read their prompts. Auto also checks that the bundled C++ worker can initialize. Startup never installs pending providers.

Lookup locations, in precedence order (top wins):

| Priority | Location | Purpose |
|---|---|---|
| 1 | `<exe_dir>/code_modes/` | **Bundled modes** shipped with Freehands. Cannot be shadowed by user registrations. |
| 2 | `$FREEHANDS_HOME/code_modes/<name>/` | **User drop-in provider** (`plugin.toml` + worker files; default home `~/.freehands`). Folder name must match `name` in `plugin.toml`. Takes precedence over shipped optional definitions with the same ID. |
| 3 | `$FREEHANDS_HOME/code_modes/<name>.toml` | **Managed registration** written by `code_mode add` or `code_mode install`. Stores resolved absolute paths only; original worker files stay in place. |
| 4 | `<exe_dir>/optional_code_modes/<name>/` | **Shipped optional modes** (`babashka`, `nbb`, `python`). Discoverable as *pending*; never enabled in Auto or run without explicit approval. |

- A drop-in folder whose `plugin.toml` points directly to an existing executable (no `{tool:NAME}` placeholders) is **immediately ready**—no `add` or `install` step needed.
- A provider with `mise.toml` and `{tool:NAME}` placeholders stays **pending** until you approve installation, which saves a resolved `<name>.toml` in `$FREEHANDS_HOME/code_modes/`.
- Normal execution uses the resolved paths directly and never invokes `mise` or reads `mise.toml`.

---

## Enable shipped optional modes (`babashka`, `nbb`, `python`)

Install a current [mise](https://mise.jdx.dev/) on `PATH` (tested with 2026.12.16+ for lockfile v5 and native npm locks). No optional runtime is downloaded or added to Auto by default.

- **Switch this session (`/code`):** Type `/code ` (with a space) or click the mode label in the composer, then pick `/code python`, `/code babashka` or `/code nbb` (marked **Install via mise**). Choose **Yes** to download the locked runtime, run a handshake check, and switch this session. Declining or canceling leaves your current mode and live bindings intact. Switching does not edit `config.json` or Auto.
- **Enable in Auto (`/settings`):** Open `/settings` (or **Settings** on desktop), check the desired providers under `auto_providers`, and choose **Apply**. Freehands prompts separately for each pending provider (**No** is default; **Cancel** or **Esc** stops the active install and returns to your draft without applying it). Already-completed installs remain available and are not reinstalled later.
- **CLI:**
  ```sh
  freehands code_mode list                # Show installed and pending providers
  freehands code_mode install python      # Or: babashka, nbb
  freehands --tool python               # Start a session with it
  ```
  For unattended installs, pass `--yes` (`-y`) **only after reviewing the provider**.

---

## Add a custom third-party code mode

Start from the [wire protocol v1 reference](code-mode-protocol.md) to build your own worker, or clone an existing trusted provider outside your project workspace.

### 1. Choose how to register it

- **Drop-in folder (no CLI needed if no mise):** Copy the provider into `$FREEHANDS_HOME/code_modes/<name>/` where `<name>` matches `name` in `plugin.toml`. If it uses `{tool:NAME}` placeholders, finish with `/code <name>`, `/settings`, or `freehands code_mode install <name>`.
- **External directory (keep files anywhere):** Register a checkout or folder in place with `add`—Freehands reads `name` from `plugin.toml` and saves a resolved manifest at `$FREEHANDS_HOME/code_modes/<name>.toml`:
  ```sh
  freehands code_mode add ~/repos/my-provider
  ```
  *(The legacy `add NAME DIRECTORY` syntax still works and checks that `NAME` matches the manifest; `add --mise NAME DIRECTORY` explicitly approves mise installation.)*

### 2. Without mise (local executable)

If your worker uses an interpreter or binary already installed on your machine, point `command` directly at it (absolute path, or relative to `plugin.toml`—Freehands does not search `PATH`):

```toml
# ~/repos/my-python/plugin.toml
name = "python"
protocol = 1
command = "/usr/bin/python3"
args = ["-I", "-u", "{plugin}/worker.py"]

[capabilities]
persistent = true
bindings = true
diagnostics = true
```

```sh
freehands code_mode add ~/repos/my-python   # Registers metadata only; does not execute code
freehands code_mode check python            # Verifies the worker handshake
freehands --tool python
```

### 3. With mise (locked external runtime)

If your custom provider needs a pinned runtime via mise, place `mise.toml` and `mise.lock` (plus any `.mise/locks/` generated by `mise lock`) beside `plugin.toml`, and use `{tool:NAME}` as the entire `command` or a separate `args` element:

```text
~/.freehands/code_modes/my-ruby/
    plugin.toml      # command = "{tool:ruby}", args = ["{plugin}/worker.rb"]
    mise.toml        # [tools]\nruby = "3.4"
    mise.lock        # Generated by provider author with `mise lock`
    worker.rb
```

On approval (`code_mode install my-ruby`, `code_mode add ~/repos/my-ruby`, `/code my-ruby`, or `/settings`), Freehands:
1. Runs `mise install --locked` in the provider directory (requiring checksums, with hooks/env disabled).
2. Resolves each `{tool:NAME}` binary via `mise which NAME`.
3. For `python_requirements = true` only, creates a private virtual environment and installs hash-locked wheels from the provider’s `requirements.txt` using the resolved Python’s pip.
4. Runs `freehands code_mode check` in a temporary staging home.
5. Publishes `$FREEHANDS_HOME/code_modes/<name>.toml` only if the check passes.

See [Author a provider with mise](code-mode-protocol.md#author-a-provider-with-mise) for lockfile generation (`mise lock --platform ...`), launcher argument patterns, and full manifest/protocol rules.

---

## Select, update, or remove a provider

```sh
freehands code_mode check babashka       # Verify the worker handshake in a temp dir
freehands --tool babashka                # Single-mode session
freehands --auto-providers bash,babashka # Override Auto providers for one session
```

[Auto](code-modes.md#auto-mode) uses only the bundled modes by default. To persist custom or optional providers in Auto, select them under `auto_providers` in `/settings` and click **Apply**, or merge into `$FREEHANDS_HOME/config.json`:

```json
{"tool": "auto", "auto_providers": ["bash", "babashka"]}
```

`auto_providers` replaces the default list. **Apply** updates a live Auto session between turns unless `--auto-providers` or `FREEHANDS_AUTO_PROVIDERS` pins it; after editing `config.json` by hand, run `/code auto` to reload.

- **Remove:** First deselect the provider in `/settings`, then run `freehands code_mode remove <name>`. Close sessions using the provider first. This deletes `$FREEHANDS_HOME/code_modes/<name>.toml` and its Freehands-managed Python environment, if any. It leaves worker files, user-created environments and shared mise tools intact. A shipped optional mode or drop-in folder left in place becomes pending again; move a drop-in folder out of `code_modes/` to stop discovery.
- **Update:** After moving a registered provider or changing its manifest or locked tools, run `freehands code_mode remove <name>`, re-run `add` or `install`, and restart Freehands.
