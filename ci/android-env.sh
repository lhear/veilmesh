# Source with VEILMESH_ARCH=x64 or arm64 before building the core or the APK.
case ${VEILMESH_ARCH:-arm64} in
    arm64) android_cpu=aarch64; android_abi=arm64-v8a ;;
    x64)   android_cpu=x86_64; android_abi=x86_64 ;;
    *) echo 'Expected VEILMESH_ARCH=arm64 or x64' >&2; return 2 ;;
esac
android_target="$android_cpu-linux-android"
android_llvm="${ANDROID_NDK_HOME:?Set ANDROID_NDK_HOME}/toolchains/llvm/prebuilt/linux-x86_64/bin"
android_cc="$android_llvm/${android_target}24-clang"
export "CC_${android_cpu}_linux_android=$android_cc" "CXX_${android_cpu}_linux_android=$android_cc++"
export "AR_${android_cpu}_linux_android=$android_llvm/llvm-ar"
export "CARGO_TARGET_${android_cpu^^}_LINUX_ANDROID_LINKER=$android_cc"
export "CARGO_TARGET_${android_cpu^^}_LINUX_ANDROID_RUSTFLAGS=-C link-arg=-Wl,-z,max-page-size=16384"
