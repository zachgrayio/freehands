# Unlike command -v, hash rejects a non-executable file named rg.
if ! { declare -F rg || alias rg; } >/dev/null 2>&1; then
    if hash rg 2>/dev/null; then
        function rg { command rg --no-require-git "$@"; }
    else
        function rg { "$FREEHANDS_EXE" rg "$@"; }
    fi
fi
