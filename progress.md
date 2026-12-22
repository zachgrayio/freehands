# Bazel migration checklist (temporary)

- [x] Initial C++ interpreter and optional Windows Bazel distribution
- [x] Shared high-performance C++ prelude and end-to-end worker coverage
- [ ] Production readiness: platform validation, lifecycle and recovery
- [x] Generic protocol benchmarks across installed providers, temporary fixtures, throughput and latency
- [x] Bazel build, run and test targets for the Cargo-bootstrapped pipeline generator
- [x] Bazel targets for remaining providers, distribution, install and CI utilities
- [x] Granular library and test targets; decide Nextest integration
- [x] Linux Buildkite Bazel primitives and Bazelisk provisioning; preserve Cargo bootstrap
- [x] Native Buildkite migration and release packaging
- [x] CI rc import and persistent Linux/macOS disk cache where available
- [x] Gate uncached platforms and benchmarks; preserve benchmark results
- [x] Document setup, builds, tests, install and Cargo fallback
- [ ] Push branch, open PR, verify CI and resolve failures

Draft PR: https://github.com/zachgrayio/freehands/pull/31. Windows: five-provider layout and extracted ZIP handshakes passed. Linux #99: Cargo tests passed; native pkg-config paths rejected by rules_rs. Bazel runs the host suites; Windows isolates core tests by process.
