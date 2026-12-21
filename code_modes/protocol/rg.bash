# Unlike command -v, hash rejects a non-executable file named rg.
if ! { declare -F rg || alias rg || hash rg; } >/dev/null 2>&1; then
    function rg { "$FREEHANDS_EXE" rg "$@"; }
fi
