#!/usr/bin/env bash
# One publisher owns the tag. A failed first upload leaves a resumable draft.
set -euo pipefail
export LC_ALL=C
cd "${1:?Expected downloaded assets directory}"
tag=${GITHUB_REF_NAME:?Missing tag}
repo=${GITHUB_REPOSITORY:?Missing repository}
assets=()
for arch in x64 arm64; do
    assets+=("veilmesh-linux-$arch.tar.gz" "veilmesh-darwin-$arch.tar.gz"
             "veilmesh-windows-$arch.zip" "veilmesh-android-$arch.zip"
             "veilmesh-android-$arch.apk" "veilmesh-windows-desktop-$arch.zip"
             "veilmesh-windows-desktop-$arch.msi")
done
for asset in "${assets[@]}"; do
    [[ -s $asset ]] || { echo "Missing release asset: $asset" >&2; exit 1; }
done
sha256sum "${assets[@]}" > SHA256SUMS
assets+=(SHA256SUMS)
if details=$(gh release view "$tag" -R "$repo" --json isDraft,assets); then
    # A successful rerun must work even when published release assets are immutable.
    if [[ $(jq -r .isDraft <<< "$details") == false ]]; then
        missing=$(comm -23 <(printf '%s\n' "${assets[@]}" | sort) \
            <(jq -r '.assets[].name' <<< "$details" | sort))
        if [[ -z $missing ]]; then echo "Release $tag already has all assets."; exit 0; fi
    fi
else
    flags=(--verify-tag --draft --title "$tag" --generate-notes)
    if [[ ${tag%%+*} == *-* ]]; then flags+=(--prerelease); fi
    gh release create "$tag" -R "$repo" "${flags[@]}"
fi
gh release upload "$tag" -R "$repo" --clobber "${assets[@]}"
if [[ $(gh release view "$tag" -R "$repo" --json isDraft --jq .isDraft) == true ]]; then
    gh release edit "$tag" -R "$repo" --draft=false
fi
