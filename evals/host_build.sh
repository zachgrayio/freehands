#!/usr/bin/env bash
# Compare the actual GUI-capable host artifacts, not the worker bundles.
# Run from the repository root. Inputs/downloads may be warm, actions never are.
set -euo pipefail
out=$(realpath -m "${1:?provide a fresh output directory}")
mkdir "$out"
git rev-parse HEAD > "$out/revision"
mkdir "$out/source"
git archive HEAD | tar -xf - -C "$out/source"
cd "$out/source"
for host in blood rust; do
    case "$host" in
        blood) target=//blood:host; path=blood/freehands-blood.exe ;;
        rust) target=//tools/distribution:executables; path=src/bin/freehands ;;
    esac
    base=$(mktemp -d "$out/$host-XXXXXXXX")
    echo "Building $target (log: $out/$host.log)"
    /usr/bin/time -v -o "$out/$host.time" bazel --batch --output_base="$base" build \
        --output_groups=default --nobuild_runfile_links --jobs=12 --symlink_prefix=/ \
        -c opt --disk_cache= --remote_cache= --noremote_accept_cached \
        --noremote_upload_local_results "$target" > "$out/$host.log" 2>&1
    cp -L "$base"/execroot/_main/bazel-out/*-opt/bin/"$path" "$out/$host"
    # Bazel makes tree artifacts read-only, including their directories.
    find "$base" -type d -exec chmod u+w {} +
    rm -rf -- "$base"
    /usr/bin/strip -o "$out/$host.stripped" "$out/$host"
    wc -c "$out/$host" "$out/$host.stripped"
    grep -E 'Elapsed|User time|System time|Maximum resident' "$out/$host.time"
done
