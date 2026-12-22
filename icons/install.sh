#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
id=io.github.zachgrayio.Freehands
case $(uname -s) in
    Linux)
        data=${XDG_DATA_HOME:-$HOME/.local/share}
        exe=$HOME/.local/bin/freehands
        bazel run -c opt //tools/distribution:install -- --root "$HOME/.local"
        install -Dm644 icons/freehands.png "$data/icons/hicolor/1024x1024/apps/$id.png"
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
        stage=$(mktemp -d)
        trap 'rm -rf "$stage"' EXIT
        bazel run -c opt //tools/distribution:install -- --root "$stage"
        cp -R "$stage/lib/freehands/." "$app/MacOS/"
        install -m644 icons/freehands.icns "$app/Resources/"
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
