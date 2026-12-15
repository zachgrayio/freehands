## All tasks

Pass includes exceptions as failures. Resource means use measured runs only.

| Arm | Pass | Wilson 95% | Exceptions | Measured | Flat $/task | Mean in | Mean out | Cache | Exec | Edits | Sync |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| rust-self | 5/9 (56%) | 27%–81% | 1 | 8 | $0.154 | 33,972 | 1,251 | 81.1% | 54.7s | 1 | 3.95s |
| rust-api | 5/9 (56%) | 27%–81% | 1 | 8 | $0.169 | 35,174 | 1,503 | 81.6% | 56.4s | 0 | 0.00s |
| assistant1-self | 5/9 (56%) | 27%–81% | 0 | 9 | $0.154 | 29,808 | 1,193 | 75.8% | 76.5s | 1 | 4.35s |
| assistant1-api | 6/9 (67%) | 35%–88% | 0 | 9 | $0.153 | 30,597 | 1,205 | 77.6% | 52.3s | 0 | 0.00s |
| codex | 5/9 (56%) | 27%–81% | 4 | 5 | $0.381 | 165,457 | 1,441 | 90.3% | 47.5s | — | — |

## Shared exception-free tasks

build-cython-ext, log-summary-date-ranges, polyglot-c-py, regex-log

| Arm | Pass | Wilson 95% | Exceptions | Measured | Flat $/task | Mean in | Mean out | Cache | Exec | Edits | Sync |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| rust-self | 4/4 (100%) | 51%–100% | 0 | 4 | $0.193 | 53,493 | 1,441 | 86.0% | 46.9s | 0 | 3.76s |
| rust-api | 4/4 (100%) | 51%–100% | 0 | 4 | $0.203 | 52,886 | 1,647 | 85.9% | 44.6s | 0 | 0.00s |
| assistant1-self | 4/4 (100%) | 51%–100% | 0 | 4 | $0.199 | 47,645 | 1,470 | 81.9% | 45.5s | 0 | 4.16s |
| assistant1-api | 4/4 (100%) | 51%–100% | 0 | 4 | $0.205 | 52,458 | 1,532 | 83.9% | 45.4s | 0 | 0.00s |
| codex | 4/4 (100%) | 51%–100% | 0 | 4 | $0.385 | 163,136 | 1,513 | 90.1% | 46.5s | — | — |

## Sensitivity: omit tasks with a missing verifier runtime

| Arm | Pass | Wilson 95% | Exceptions | Measured | Flat $/task | Mean in | Mean out | Cache | Exec | Edits | Sync |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| rust-self | 5/7 (71%) | 36%–92% | 1 | 6 | $0.156 | 38,252 | 1,214 | 83.3% | 44.1s | 1 | 3.46s |
| rust-api | 5/7 (71%) | 36%–92% | 1 | 6 | $0.173 | 40,005 | 1,488 | 83.7% | 50.3s | 0 | 0.00s |
| assistant1-self | 5/7 (71%) | 36%–92% | 0 | 7 | $0.148 | 30,649 | 1,126 | 78.0% | 68.9s | 1 | 3.45s |
| assistant1-api | 6/7 (86%) | 49%–97% | 0 | 7 | $0.156 | 34,113 | 1,196 | 79.8% | 44.4s | 0 | 0.00s |
| codex | 5/7 (71%) | 36%–92% | 2 | 5 | $0.381 | 165,457 | 1,441 | 90.3% | 47.5s | — | — |

## Paired differences (A minus B)

All exception-free pairs for each comparison. Mean [95% paired bootstrap interval].

| A | B | N | Flat cost Δ (USD) | Execution Δ (seconds) |
|---|---|---:|---:|---:|
| rust-self | assistant1-self | 8 | -0.010 [-0.022, +0.003] | -9.689 [-27.716, +4.947] |
| rust-api | assistant1-api | 8 | +0.010 [-0.013, +0.032] | +0.939 [-9.269, +9.815] |
| rust-self | rust-api | 7 | -0.016 [-0.047, +0.016] | +2.794 [-5.598, +12.212] |
| rust-self | codex | 4 | -0.192 [-0.382, -0.076] | +0.339 [-24.511, +24.323] |
| rust-api | codex | 5 | -0.205 [-0.371, -0.070] | +0.240 [-20.689, +15.098] |

## Task results

| Task | rust-self | rust-api | assistant1-self | assistant1-api | codex |
|---|---|---|---|---|---|
| build-cython-ext | PASS · $0.527 · 116s | PASS · $0.504 · 99s | PASS · $0.514 · 99s | PASS · $0.558 · 103s | PASS · $0.997 · 90s |
| chess-best-move | PASS · $0.073 · 27s | RuntimeError | FAIL · $0.051 · 17s | PASS · $0.101 · 27s | AgentSetupTimeoutError |
| configure-git-webserver | FAIL · $0.093 · 50s | FAIL · $0.158 · 63s | FAIL · $0.116 · 109s | FAIL · $0.104 · 61s | AgentSetupTimeoutError |
| log-summary-date-ranges | PASS · $0.055 · 12s | PASS · $0.052 · 12s | PASS · $0.062 · 17s | PASS · $0.059 · 14s | PASS · $0.172 · 52s |
| polyglot-c-py | PASS · $0.126 · 44s | PASS · $0.155 · 43s | PASS · $0.143 · 51s | PASS · $0.136 · 49s | PASS · $0.189 · 21s |
| qemu-alpine-ssh | NO UV · $0.194 · 101s | NO UV · $0.135 · 77s | NO UV · $0.216 · 101s | NO UV · $0.154 · 104s | NonZeroAgentExitCodeError |
| qemu-startup | NO UV · $0.103 · 71s | NO UV · $0.174 · 72s | NO UV · $0.141 · 105s | NO UV · $0.126 · 56s | NonZeroAgentExitCodeError |
| regex-log | PASS · $0.064 · 15s | PASS · $0.099 · 25s | PASS · $0.075 · 16s | PASS · $0.067 · 15s | PASS · $0.181 · 22s |
| sqlite-with-gcov | RuntimeError | PASS · $0.072 · 60s | PASS · $0.071 · 173s | PASS · $0.067 · 41s | PASS · $0.368 · 51s |
