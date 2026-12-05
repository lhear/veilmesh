#!/usr/bin/env bash
# Cross-link both the CLI and cdylib on Linux with clang and the Mach-O lld driver.
set -euo pipefail
case ${1:-} in x86_64|aarch64) cpu=$1 ;; *) echo 'Expected x86_64 or aarch64' >&2; exit 2 ;; esac
target="$cpu-apple-darwin"
build_dir=$(mktemp -d)
trap 'rm -r "$build_dir"' EXIT
if [[ -z ${SDKROOT:-} ]]; then
    export SDKROOT="$build_dir/MacOSX15.5.sdk"
    archive="$build_dir/MacOSX15.5.sdk.tar.xz"
    curl --fail --location --retry 3 https://github.com/joseluisq/macosx-sdks/releases/download/15.5/MacOSX15.5.sdk.tar.xz -o "$archive"
    echo "c15cf0f3f17d714d1aa5a642da8e118db53d79429eb015771ba816aa7c6c1cbd  $archive" | sha256sum --check
    tar -xf "$archive" -C "$build_dir"
fi
[[ -f "$SDKROOT/usr/lib/libSystem.tbd" ]] || { echo "Missing macOS SDK at $SDKROOT" >&2; exit 1; }
export MACOSX_DEPLOYMENT_TARGET=11.0
cat > "$build_dir/cc" <<DRIVER
#!/bin/sh
exec clang --target=$target -isysroot "\$SDKROOT" -fuse-ld=lld -mmacosx-version-min=11.0 "\$@" -Wno-unused-command-line-argument
DRIVER
chmod +x "$build_dir/cc"
export "CC_${cpu}_apple_darwin=$build_dir/cc" "AR_${cpu}_apple_darwin=$(command -v llvm-ar)"
export "RANLIB_${cpu}_apple_darwin=$(command -v llvm-ranlib)" "CARGO_TARGET_${cpu^^}_APPLE_DARWIN_LINKER=$build_dir/cc"
cargo build --locked --release --target "$target"
dir="${CARGO_TARGET_DIR:-target}/$target/release"
expected=$cpu
if [[ $cpu == aarch64 ]]; then expected=arm64; fi
for binary in "$dir/veilmesh" "$dir/libveilmesh.dylib"; do
    file "$binary" | grep -F "Mach-O 64-bit" | grep -F "$expected"
    llvm-objdump --macho --dylibs-used "$binary" | grep -F /usr/lib/libSystem.B.dylib
done
