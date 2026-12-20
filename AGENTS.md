# Testing

- Always run Rust tests with Cargo Nextest. Use `cargo nt`, the repository alias for `cargo nextest run --locked`.
- Leave test concurrency at Nextest’s default for maximum throughput. Never arbitrarily limit test threads.
