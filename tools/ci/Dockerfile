# Bump the image revision in gen_ci_pipeline.rs whenever this file changes.
FROM rust:1.100.1-bookworm

# Native Rust/Stylo, windowing, linker and OCaml bootstrap prerequisites.
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      clang cmake lld pkg-config python3 libfontconfig1-dev libwayland-dev \
      libx11-dev libxkbcommon-dev libudev-dev rsync unzip \
 && rm -rf /var/lib/apt/lists/*

RUN rustup set auto-self-update disable \
 && rustup component add rustfmt clippy \
 && cargo install --locked cargo-nextest --version 0.9.154

# build.rs owns the private opam switch. Keep it on the same volume as Cargo,
# not in an image layer or a container's writable overlay.
RUN mkdir -p /root/.cache && ln -s /cache/bkcache /root/.cache/freehands
ENV FREEHANDS_CI_CONTAINER=1
