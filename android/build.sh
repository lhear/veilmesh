#!/usr/bin/env bash
# Build an single-ABI APK using Android SDK tools, the NDK, Rust and JDK 17.
set -euo pipefail
cd "$(dirname "$0")"
app_dir=$PWD
repo=$(dirname "$app_dir")
sdk=${ANDROID_HOME:-${ANDROID_SDK_ROOT:-}}
: "${sdk:?Set ANDROID_HOME to the Android SDK}"
: "${ANDROID_NDK_HOME:?Set ANDROID_NDK_HOME to an installed NDK}"
bt=${ANDROID_BUILD_TOOLS:-$sdk/build-tools/35.0.0}
jar=${ANDROID_PLATFORM_JAR:-$sdk/platforms/android-35/android.jar}
arch=${VEILMESH_ARCH:-arm64}
source "$repo/ci/android-env.sh"
core=${VEILMESH_NATIVE_LIBRARY:-}
if [[ -z $core ]]; then
    cargo build --manifest-path "$repo/Cargo.toml" --release --locked --target "$android_target" --lib
    core="${CARGO_TARGET_DIR:-$repo/target}/$android_target/release/libveilmesh.so"
fi
out=$(mktemp -d)
trap 'rm -r "$out"' EXIT
src="$app_dir/app/src/main"
lib="$out/lib/$android_abi"
dist=${VEILMESH_DIST_DIR:-$repo/dist}
mkdir -p "$out/classes" "$out/gen" "$lib" "$dist"
cp "$core" "$lib/libveilmesh.so"
"$android_cc" -Wall -Werror -O2 -shared -fPIC -Wl,-z,max-page-size=16384 -I"$repo/include" "$src/cpp/bridge.c" -L"$lib" -lveilmesh -o "$lib/libveilmesh_jni.so"
"$bt/aapt2" compile --dir "$src/res" -o "$out/res.zip"
"$bt/aapt2" link -I "$jar" --manifest "$src/AndroidManifest.xml" --java "$out/gen" -o "$out/base.apk" "$out/res.zip"
find "$src/java" "$out/gen" -name '*.java' > "$out/sources"
javac --release 8 -encoding UTF-8 -classpath "$jar" -d "$out/classes" @"$out/sources"
(cd "$out/classes" && jar cf "$out/classes.jar" .)
"$bt/d8" --release --min-api 24 --lib "$jar" --output "$out" "$out/classes.jar"
python3 - "$out" <<'PY'
from pathlib import Path
import sys,zipfile
d=Path(sys.argv[1])
with zipfile.ZipFile(d/'base.apk','a',zipfile.ZIP_DEFLATED) as z:
    for f in [d/'classes.dex',*sorted((d/'lib').rglob('*.so'))]: z.write(f,f.relative_to(d))
PY
"$bt/zipalign" -f -P 16 4 "$out/base.apk" "$out/aligned.apk"
keys=${VEILMESH_SIGNING_DIR:-${XDG_DATA_HOME:-$HOME/.local/share}/veilmesh-android}
mkdir -p "$keys"
if [[ ! -e "$keys/signing.jks" ]]; then
    (umask 077
     openssl rand -hex 32 > "$keys/password"
     keytool -genkeypair -keystore "$keys/signing.jks" -storepass:file "$keys/password" -keypass:file "$keys/password" -alias veilmesh -keyalg RSA -keysize 3072 -validity 10000 -dname "CN=Veilmesh Android")
fi
apk="$dist/veilmesh-android-$arch.apk"
"$bt/apksigner" sign --ks "$keys/signing.jks" --ks-pass "file:$keys/password" --v4-signing-enabled false --out "$apk" "$out/aligned.apk"
"$bt/apksigner" verify "$apk"
echo "$apk"
