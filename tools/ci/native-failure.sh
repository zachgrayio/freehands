#!/usr/bin/env bash
# Attach a diagnostic status to the existing build, never a new job. Only
# report fixed phase labels, rustc codes or a tracked test function name.
# Neither build output nor environment variables belong in notifications.
set -euo pipefail
case ${BUILDKITE_STEP_KEY:-} in check-macos|check-windows) ;; *) exit 0 ;; esac
phase=restore
while IFS= read -r line; do
    line=${line%$'\r'}
    case $line in
        '--- Fetch dependencies') phase=fetch ;;
        '--- Compile application') phase=compile ;;
        '--- Application tests') phase=tests ;;
        '--- GUI tests') phase=gui ;;
        '--- Peer stress tests') phase=stress ;;
        'error[E'*)
            if [[ $line =~ ^error\[(E[0-9]{4})\] ]]; then
                phase=$phase/${BASH_REMATCH[1]}; break
            fi ;;
        'error: failed to run custom build command for '*) phase=$phase/build-script; break ;;
        'error: linking with '*) phase=$phase/link; break ;;
        *FAIL*|*TIMEOUT*)
            if [[ $line =~ ^[[:space:]]*(FAIL|TIMEOUT)[[:space:]].*[[:space:]:]([a-z_][a-z0-9_]*)$ ]]; then
                name=${BASH_REMATCH[2]}
                if git grep -Fq "fn $name(" -- '*.rs'; then phase=$phase/$name; break; fi
            fi ;;
    esac
done
printf 'steps: []\nnotify:\n  - github_commit_status:\n      context: "buildkite/freehands/%s/%s"\n' "$BUILDKITE_STEP_KEY" "$phase" |
    buildkite-agent pipeline upload --no-interpolation
