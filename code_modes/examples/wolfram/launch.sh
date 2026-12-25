#!/bin/sh
# A resident kernel subprocess would fail the host's foreground process check.
set -eu
case "$2" in
    /*) if [ ! -x "$2" ]; then
            echo "Set WolframKernel in plugin.toml: $2 is not executable" >&2
            exit 1
        fi ;;
    *) echo 'Expected an absolute WolframKernel path in plugin.toml' >&2; exit 1 ;;
esac
if [ ! -r "${1%/*}/pipe.so" ]; then
    echo 'Build pipe.so in the provider directory first (see README.md)' >&2
    exit 1
fi
# Keep startup banners, license prompts and ordinary stdio off the wire.
exec "$2" -noinit -noprompt -script "$1" 3<&0 4>&1 </dev/null 1>&2
