# Legacy Linux comparison: Terminal-Bench Sample 2.0

On December 16, 2026, each of three configurations attempted nine tasks twice using GPT-6.3-Astra at medium effort. The [54 sanitized trials](native-linux-legacy.csv) include the original attempts, not diagnostic reruns. This is not Terminal-Bench 4 or the [26-task pilot](native-linux-pilot.md).

| Arm | Raw pass | Setup errors | Broken verifiers | Matched pass | Mean flat USD | Input | Output | Execution s |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Rust self | 11/18 | 0 | 4 | 8/11 | 0.1833 | 47,982 | 1,252 | 37.5 |
| Rust API | 12/18 | 0 | 4 | 9/11 | 0.1568 | 30,496 | 1,271 | 51.5 |
| Codex | 9/18 | 7 | 0 | 9/11 | 0.3647 | 154,886 | 1,403 | 35.8 |

## Interpretation

Means include successes and failures on the same 11 task-rounds across all three arms. Self used 49.7% less normalized cost and 69.0% fewer input tokens than Codex; it passed one fewer chess trial and averaged 1.7 seconds longer. Six unique tasks contributed to the matched subset. Do not treat the two rounds as independent task samples or infer an accuracy advantage.

All six Git webserver attempts failed their verifier. QEMU checks on both Rust arms could not install `uv`; Codex could not finish setup on either QEMU task, both SQLite trials, or one polyglot trial. Infrastructure failures count against raw pass rates. Missing usage is blank, never zero. Execution excludes setup and verification. Flat cost is normalized at $10/$1/$50 per million uncached input/cached input/output tokens for comparison to earlier reports; not actual billing.

## Recreate the CSV

Set `RUN` to the private run directory. From the repository root, run `python3.12 evals/export_native.py "$RUN/jobs" > evals/native-linux-legacy.csv`.
