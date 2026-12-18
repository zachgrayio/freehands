#!/usr/bin/env bash
# Test-only copy. No changes to application source, dependencies, or profiles.
set -euo pipefail
cd "$(dirname "$0")/../.."
probe="$PWD/tools/viewport-probe"
os=$(uname -s)
case "$os" in MINGW*|MSYS*) os=Windows;; esac
out="$PWD/target/viewport-probe/$os"
mkdir -p "$out"
dir=$(mktemp -d "${TMPDIR:-/tmp}/freehands-view.XXXXXXXX")
trap 'rm -rf "$dir"' EXIT
# The historical experiment patches the old cumulative-height renderer.
git archive 948bf8d -- Cargo.toml Cargo.lock src tests examples | tar -xf - -C "$dir"
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-"$out/build"}
cd "$dir"
cat "$probe/deps.toml" >> Cargo.toml
git apply --no-index "$probe/integrate.patch"
cp "$probe/probe.rs" src/bin/freehands/ui/feed/
cargo fetch --target "$(rustc -vV | awk '/host:/ {print $2}' | tr -d '\r')" > "$out/fetch.log" 2>&1
cp Cargo.lock "$out/probe.lock"
args=(--release --bin freehands --locked --offline)
header='allocator,mode,pages,work,frames,feed_p50_ns,feed_p95_ns,frame_p50_ns,allocs,reallocs,bytes,net_bytes,slots,hwm_kib'
measure() {
    local variant=$1 mode=$2 file=$3 log="$out/$1-$2.log"
    local -a features=()
    case "$variant" in
        counts) features=(--features stats_alloc);;
        jemalloc) features=(--features tikv-jemallocator);;
    esac
    if ! PROBE_MODE="$mode" cargo test "${args[@]}" "${features[@]}" viewport_bench -- --ignored --nocapture --test-threads=1 > "$log" 2>&1; then
        tail -24 "$log"; return 1
    fi
    grep -q 'ROW,' "$log" || { tail "$log"; return 1; }
    sed -n 's/.*ROW,//p' "$log" >> "$file"
}
run() {
    local variant=$1 mode file="$out/$1.csv"
    echo "$header" > "$file"
    for mode in ${PROBE_MODES:-baseline cells wrap both}; do
        measure "$variant" "$mode" "$file"
    done
    echo "$file"
}
repeat() {
    local n mode variant file="$out/repeats.csv"
    local -a modes variants
    echo "$header" > "$file"
    for n in 1 2 3 4 5; do
        if ((n % 2)); then
            modes=(baseline cells wrap both); variants=(system jemalloc)
        else
            modes=(both wrap cells baseline); variants=(jemalloc system)
        fi
        for mode in "${modes[@]}"; do
            for variant in "${variants[@]}"; do
                if [[ $variant == jemalloc && $os != Linux ]]; then continue; fi
                PROBE_SIZES=1000 measure "$variant" "$mode" "$file"
            done
        done
    done
    echo "$file"
}
for job in "${@:-all}"; do
    case "$job" in
        all|check|system|counts|jemalloc|repeat) ;;
        *) echo "Unknown benchmark: $job" >&2; exit 2;;
    esac
    if [[ $job == check || $job == all ]];then
        for mode in baseline cells wrap both; do
            log="$out/check-$mode.log"
            if ! PROBE_MODE="$mode" cargo test "${args[@]}" > "$log" 2>&1; then tail -22 "$log";exit 1;fi
            grep 'test result:' "$log"
        done
    fi
    if [[ $job == system || $job == all ]]; then run system; fi
    if [[ $job == counts || $job == all ]]; then PROBE_SIZES=${COUNT_SIZES:-1000} run counts; fi
    if [[ $job == jemalloc || ( $job == all && $os == Linux ) ]]; then
        [[ $os == Linux ]] || { echo 'Run the jemalloc comparison on Linux.'; exit 2; }
        run jemalloc
    fi
    if [[ $job == repeat ]]; then repeat; fi
done
