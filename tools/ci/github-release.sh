#!/usr/bin/env bash
# Only the final Linux host job needs GitHub write access. Never create a tag.
set -euo pipefail
repo=zachgrayio/freehands
tag=${BUILDKITE_TAG:?expected an existing release tag}
number='(0|[1-9][0-9]*)'
if ! [[ $tag =~ ^v${number}\.${number}\.${number}$ ]]; then
    echo 'Expected a version tag such as v1.2.3' >&2
    exit 1
fi
commit=$(git rev-parse HEAD)
[[ $commit == "$BUILDKITE_COMMIT" ]] || { echo 'Checkout does not match build commit' >&2; exit 1; }

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
linux=freehands-linux-x86_64.tar.gz
mac=freehands-macos-arm64.tar.gz
windows=freehands-windows-x64.zip
buildkite-agent artifact download "$linux" . --step package-linux
buildkite-agent artifact download "$mac" . --step check-macos
buildkite-agent artifact download "$windows" . --step check-windows
for asset in "$linux" "$mac" "$windows"; do
    [[ -s $asset && ! -L $asset ]] || { echo "Missing or invalid $asset" >&2; exit 1; }
done
sha256sum "$linux" "$mac" "$windows" > SHA256SUMS

# Pin gh rather than relying on software installed on the hosted agent.
version=2.108.0
cli="gh_${version}_linux_amd64"
curl -fsSL --retry 3 "https://github.com/cli/cli/releases/download/v$version/$cli.tar.gz" -o gh.tgz
echo '09e70fd99387e52be0194131aafbac111d3404970ccc0a936f77654bba5f691e  gh.tgz' | sha256sum -c -
tar -xzf gh.tgz "$cli/bin/gh"
gh="./$cli/bin/gh"
GH_TOKEN=$(buildkite-agent secret get GITHUB_RELEASE_TOKEN)
export GH_TOKEN GH_PROMPT_DISABLED=1 GH_NO_UPDATE_NOTIFIER=1
# Resolve annotated and lightweight tags to the commit GitHub sees now.
remote=$("$gh" api "repos/$repo/commits/refs/tags/$tag" --jq .sha)
[[ $remote == "$commit" ]] || { echo 'Remote tag does not match tested commit' >&2; exit 1; }
# Unlike the lookup-by-tag endpoint, listing also finds unpublished drafts.
releases=$("$gh" api --paginate "repos/$repo/releases?per_page=100" --jq '.[].tag_name')
if grep -Fxq -- "$tag" <<< "$releases"; then
    echo "A release already exists for $tag; inspect it rather than overwriting it." >&2
    exit 1
fi
"$gh" release create "$tag" --repo "$repo" --verify-tag --draft --generate-notes \
    --title "Freehands $tag" "$linux" "$mac" "$windows" SHA256SUMS
