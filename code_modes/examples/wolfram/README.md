# Wolfram Language code mode

An optional [protocol v1](../../../docs/code-mode-protocol.md) provider for local symbolic computation. Freehands sends Wolfram Language directly to one `WolframKernel` per live notebook. No Python runtime, cloud evaluation or change to the default providers. The engine is separately installed and licensed; check the terms for your intended use.

## Try it

Tested on macOS (Apple silicon) with an activated Wolfram Engine 15.0, a C compiler and Freehands. Install and activate the engine first. `wolframscript -local -code '2+2'` should print `4`. The worker uses the **kernel**, not `wolframscript`.

Review the files before installing. Workers and cells are **not sandboxed**. From the Freehands source root, copy the provider to a trusted directory outside the workspace the agent edits:

```sh
provider="$HOME/.local/share/freehands-wolfram"
mkdir -p "$provider"
cp code_modes/examples/wolfram/{plugin.toml,launch.sh,pipe.c,worker.wl,scheduler.wl,test_worker.py} "$provider/"
cd "$provider"
# If needed, edit the last args entry in plugin.toml to point to WolframKernel.
cc -O2 -shared -fPIC pipe.c -o pipe.so
freehands code_mode add wolfram "$provider"
freehands code_mode check wolfram
```

`check` verifies the prompt and handshake, not evaluation. For the real-kernel tests run `python3 test_worker.py -v` here (Python 3.11+ for tests only). Do not rebuild a loaded library; stop the worker first. To change a registered manifest, remove and add it again. `freehands code_mode remove wolfram` unregisters the provider without deleting this directory.

From a **different** project, run `freehands --tool wolfram`, or `freehands --auto-providers ocaml,wolfram,bash` to combine derivations with editing and tests. Open `/code` and run `twice[t_] := 2 t` and then `twice[21]` in separate cells. Expect `42` and a `twice` function in Environment. Switching modes resets live definitions.

## Demo: a passing grid test can hide a scheduling regression

Ask the agent:

> Model a hypothetical packing score `(cpu + memory)/2 - p (cpu - memory)^2` on the unit square, with nonnegative penalty `p`. Derive the exact penalties for which increasing either input never lowers the score. Compare with checking only increases of 10 percentage points. Give a failing 1-point example using exact arithmetic.

Or run the five blank-line-separated cells in [scheduler.wl](scheduler.wl) in a fresh notebook. This is an illustrative scoring policy, not a claim about Kubernetes' implementation.

1. Define `score` and reproduce a score drop of `-1/75` at `p = 1/3`.
2. Reuse it with `D`, `ForAll` and `Reduce`. Both partial derivatives are nonnegative everywhere exactly when `0 <= p <= 1/4`.
3. Reuse `domain` and `score` with a fixed step of `1/10` at **every** feasible starting point. By symmetry one coordinate suffices. The weaker condition allows `0 <= p <= 5/19`.
4. Substitute `p = 13/50` into both saved conditions: `{False, True}`.
5. At zero memory, increasing CPU from 99% to 100% **lowers** the score by `87/500000`. That pair is a concrete regression test. Verify rounding and normalization separately in any real implementation.

## Runtime contract

- Use explicit names, not notebook history (`%`). The kernel parses the cell under `HoldComplete` before evaluation. `Print`, messages and the last non-`Null` result go to the cell output. Use `;` to suppress results, `Short` for large expressions and `Export` for graphics. There is no notebook front end.
- Syntax errors, aborts, uncaught throws and final `$Failed`, `$Aborted` or `Failure` results fail the cell. Ordinary messages are not failures. Definitions and file writes are **not** rolled back. A timeout discards the kernel. No `pop`, `inspect`, draft checking or background jobs.
- The launcher replaces itself with the kernel; a wrapper keeping a child kernel alive would violate the host's process checks. The small POSIX library reads/writes exact byte counts on dedicated descriptors and marks them close-on-exec. Build it only in the trusted provider directory. On host drain the worker closes WSTP links (some importers launch converters). Do not depend on persistent links or external processes. The host can reset the kernel if helpers survive.
