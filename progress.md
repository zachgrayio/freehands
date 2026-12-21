# Bazel migration checklist (temporary)

- [x] Initial C++ interpreter and optional Windows Bazel distribution
- [x] Shared high-performance C++ prelude and end-to-end worker coverage
- [ ] Production readiness: platform validation, lifecycle and recovery
- [x] Generic protocol benchmarks across installed providers, temporary fixtures, throughput and latency
- [ ] Bazel build, run and test targets for the Cargo-bootstrapped pipeline generator
- [ ] Bazel targets for remaining providers, distribution, install and CI utilities
- [ ] Granular library and test targets; decide Nextest integration
- [ ] Buildkite Bazel primitives and provisioning; preserve Cargo bootstrap
- [ ] CI rc import and persistent Linux/macOS disk cache where available
- [ ] Gate uncached platforms and benchmarks; preserve benchmark results
- [ ] Document setup, builds, tests, install and Cargo fallback
- [ ] Push branch, open PR, verify CI and resolve failures
