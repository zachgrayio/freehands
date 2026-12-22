#!/usr/bin/env bash
# Publish prebuilt OCaml SDK archives for ocaml-sdk-vN tags. Never create a tag.
set -euo pipefail
repo=zachgrayio/freehands
tag=${BUILDKITE_TAG:?expected an existing ocaml-sdk-vN tag}
if ! [[ $tag =~ ^ocaml-sdk-v[1-9][0-9]*$ ]]; then
    echo 'Expected an OCaml SDK tag such as ocaml-sdk-v1' >&2
    exit 1
fi
commit=$(git rev-parse HEAD)
[[ $commit == "$BUILDKITE_COMMIT" ]] || { echo 'Checkout does not match build commit' >&2; exit 1; }

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"

linux=ocaml-sdk-x86_64-unknown-linux-gnu.tar.gz
mac=ocaml-sdk-aarch64-apple-darwin.tar.gz
windows=ocaml-sdk-x86_64-pc-windows-msvc.zip

buildkite-agent artifact download "$linux" . --step sdk-linux
buildkite-agent artifact download "$mac" . --step sdk-macos
buildkite-agent artifact download "$windows" . --step sdk-windows
for asset in "$linux" "$mac" "$windows"; do
    [[ -s $asset && ! -L $asset ]] || { echo "Missing or invalid $asset" >&2; exit 1; }
done
sha256sum "$linux" "$mac" "$windows" > SHA256SUMS

linux_sha=$(sha256sum "$linux" | awk '{print $1}')
mac_sha=$(sha256sum "$mac" | awk '{print $1}')
windows_sha=$(sha256sum "$windows" | awk '{print $1}')
base="https://github.com/$repo/releases/download/$tag"

cat > NOTES.md <<EOF
Prebuilt relocatable OCaml 5.3 SDK archives built from \`$commit\`.

Paste into \`MODULE.bazel\`:

\`\`\`starlark
ocaml_sdk = use_extension("//bazel:ocaml_sdk.bzl", "ocaml_sdk")
ocaml_sdk.prebuilt(
    urls = {
        "x86_64-unknown-linux-gnu": "$base/$linux",
        "aarch64-apple-darwin": "$base/$mac",
        "x86_64-pc-windows-msvc": "$base/$windows",
    },
    sha256s = {
        "x86_64-unknown-linux-gnu": "$linux_sha",
        "aarch64-apple-darwin": "$mac_sha",
        "x86_64-pc-windows-msvc": "$windows_sha",
    },
)
use_repo(ocaml_sdk, "ocaml_sdk")
\`\`\`
EOF

cat NOTES.md

# Pin gh rather than relying on software installed on the hosted agent.
version=2.108.0
cli="gh_${version}_linux_amd64"
curl -fsSL --retry 3 "https://github.com/cli/cli/releases/download/v$version/$cli.tar.gz" -o gh.tgz
echo '09e70fd99387e52be0194131aafbac111d3404970ccc0a936f77654bba5f691e  gh.tgz' | sha256sum -c -
tar -xzf gh.tgz "$cli/bin/gh"
gh="./$cli/bin/gh"
GH_TOKEN=$(buildkite-agent secret get GITHUB_RELEASE_TOKEN)
export GH_TOKEN GH_PROMPT_DISABLED=1 GH_NO_UPDATE_NOTIFIER=1
remote=$("$gh" api "repos/$repo/commits/refs/tags/$tag" --jq .sha)
[[ $remote == "$commit" ]] || { echo 'Remote tag does not match tested commit' >&2; exit 1; }
releases=$("$gh" api --paginate "repos/$repo/releases?per_page=100" --jq '.[].tag_name')
if grep -Fxq -- "$tag" <<< "$releases"; then
    echo "A release already exists for $tag; inspect it rather than overwriting it." >&2
    exit 1
fi
"$gh" release create "$tag" --repo "$repo" --verify-tag --prerelease --latest=false \
    --title "OCaml SDK $tag" --notes-file NOTES.md \
    "$linux" "$mac" "$windows" SHA256SUMS
