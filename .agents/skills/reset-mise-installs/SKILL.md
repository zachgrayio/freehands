---
name: reset-mise-installs
description: Reset the shipped Babashka and nbb registrations so Freehands can prompt for manual mise installation tests.
disable-model-invocation: true
---

Reset Freehands for **manual** installer testing. Do not install, verify a worker, launch the UI, close sessions, or clear shared mise tools. The user will run the installer.

## Scope

- `/reset-mise-installs` or `/reset-mise-installs both`: reset Babashka and nbb.
- `/reset-mise-installs babashka` or `/reset-mise-installs nbb`: reset only that provider.
- Append `preview` to report changes without applying them. Reject other arguments. Do not interpret arguments as paths or shell commands.

The reset removes only matching shipped registrations and removes the selected IDs from `auto_providers` and `tool` in the target home. An emptied list reverts to the bundled default. It preserves other settings, logins, saved sessions, worker sources, and mise's cache. A cache hit still requires approval.

## Run

1. Identify the active Freehands home. If `FREEHANDS_SESSION` is an absolute `HOME/sessions/ID` directory, use its grandparent (this respects `--home`). Otherwise use `FREEHANDS_HOME` if absolute, or the user's `.freehands` directory for a confirmed default install. Ask if the target is ambiguous. Never use the checkout's `.freehands` directory by inference.
2. Use the user's test executable. Prefer `FREEHANDS_EXE` if it ships `optional_code_modes/` next to it. For a checkout build, use `bazel-bin/src/bin/freehands` (`freehands.exe` on Windows). Resolve to an absolute path. If the test build is missing, stop and give the user `bazel build //src/bin:freehands`. Do not substitute an old executable on PATH.
3. Run the adjacent `reset.py` with Python 3.11+ (standard library only). Try `python3` on macOS/Linux or `py -3` on Windows. An existing interpreter from `uv python find --offline ">=3.11"` or Bazel's Python toolchain also works. Do not download anything. Use literal argument arrays, including for paths with spaces:

   ```text
   PYTHON -I -B RESET_SCRIPT --exe TEST_EXE --home HOME TARGET
   ```

4. Stop on a failed preview or an explicit `preview` request. Otherwise repeat with `--apply`. The helper checks for shipped definitions before editing, refuses conflicting drop-ins, and verifies pending status with `code_mode list` in a fresh process. Do not bypass a refusal or print the user's config. If an error occurs, report it; do not claim success.
5. Report which modes are pending and give the exact platform-quoted command to start **a new Freehands process**: `TEST_EXE --home HOME --tool auto`. Omit `--resume`, `--continue` and `--auto-providers`. If `FREEHANDS_AUTO_PROVIDERS` is set, tell the user to unset it in that terminal first. A running process retains its provider registry; `/new` and `/code auto` are not a restart.

## Manual checks

- Auto should hint only at missing shipped modes. In the composer, type `/code ` with the space. Pick a pending provider. **No** or **Esc** must preserve the current mode. **Yes** should install and switch. Repeat to test the other provider. A fresh launch should no longer suggest installed modes.
- To test both in Auto, reset both again, restart, check both in `/settings` → `auto_providers`, and choose **Apply**. Expect separate approvals. Cancel the second and check that the first stays installed but the draft is not applied.
- For a cold download or cancellation test, give the user a launch command scoped to a new terminal with a new private empty directory. Set `MISE_DATA_DIR`, `MISE_CACHE_DIR`, `MISE_STATE_DIR`, `MISE_INSTALLS_DIR` and `MISE_DOWNLOADS_DIR` to separate subdirectories there **for the test process only**. Use PowerShell on Windows or a POSIX shell on macOS/Linux. Keep those files while registrations point to them. Reset those registrations again before discarding this scratch directory. Never run `mise uninstall`, `mise prune` or delete a shared cache.
