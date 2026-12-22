#!/usr/bin/env bash
# Private build tools only. Opam's --cygwin-internal-install uses noinput,
# which still displays setup's progress window. Use hidden instead.
set -euo pipefail
cd "$1"
mkdir -p cache tmp
export TEMP=$(cygpath -w "$PWD/tmp")
export TMP=$TEMP
./setup-x86_64.exe --quiet-mode hidden --no-admin --no-write-registry \
    --no-desktop --no-shortcuts --no-startmenu --no-replaceonreboot --no-version-check \
    --root "$(cygpath -w "$PWD/root")" --local-package-dir "$(cygpath -w "$PWD/cache")" \
    --only-site --site https://cygwin.mirror.constant.com/ --packages make,tar,unzip,rsync
# Match opam's private Cygwin mount policy. Don't rewrite Windows file ACLs.
sed -i 's/ binary,/ noacl,binary,/' root/etc/fstab
for tool in cygcheck make tar unzip rsync; do
    test -f "root/bin/$tool.exe" || { echo "Missing Cygwin tool: $tool" >&2; exit 1; }
done
rm -rf cache tmp
