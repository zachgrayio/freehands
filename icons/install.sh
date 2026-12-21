#!/bin/sh
# Run after cargo build --workspace --release --bins.
set -eu
cd "$(dirname "$0")"
bin=../target/$(rustc --print host-tuple)/release/freehands
test -x "$bin" || { echo 'Build with cargo build --workspace --release --bins first.' >&2; exit 1; }
install_modes() {
    mkdir -p "$1/code_modes"
    for manifest in ../code_modes/*/plugin.toml; do
        dir=${manifest%/*}
        id_mode=${dir##*/}
        install -m755 "${bin%/*}/freehands_$id_mode" "$1/"
        install -m644 "$manifest" "$1/code_modes/$id_mode.toml"
    done
}
id=io.github.zachgrayio.Freehands
case $(uname -s) in
    Linux)
        data=${XDG_DATA_HOME:-$HOME/.local/share}
        exe=$HOME/.local/bin/freehands
        install_modes "${exe%/*}"
        install -Dm755 "$bin" "$exe"
        install -Dm644 freehands.png "$data/icons/hicolor/1024x1024/apps/$id.png"
        mkdir -p "$data/applications"
        cat > "$data/applications/$id.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Freehands
Exec="$exe" --gui
Icon=$id
StartupWMClass=$id
Terminal=false
Categories=Development;
EOF
        ;;
    Darwin)
        app=$HOME/Applications/Freehands.app/Contents
        mkdir -p "$app/MacOS" "$app/Resources"
        install_modes "$app/MacOS"
        install -m755 "$bin" "$app/MacOS/freehands"
        install -m644 freehands.icns "$app/Resources/"
        cat > "$app/MacOS/FreehandsLauncher" <<'EOF'
#!/bin/sh
cd "$HOME"
exec "$(dirname "$0")/freehands" --gui "$@"
EOF
        chmod +x "$app/MacOS/FreehandsLauncher"
        cat > "$app/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
    <key>CFBundleName</key><string>Freehands</string>
    <key>CFBundleIdentifier</key><string>$id</string>
    <key>CFBundleExecutable</key><string>FreehandsLauncher</string>
    <key>CFBundleIconFile</key><string>freehands.icns</string>
    <key>CFBundlePackageType</key><string>APPL</string>
</dict></plist>
EOF
        ;;
    *) echo 'This installer supports Linux and macOS.' >&2; exit 1 ;;
esac
