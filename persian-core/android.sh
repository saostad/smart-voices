#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
: "${ANDROID_NDK_HOME:?Set ANDROID_NDK_HOME to the Readly NDK}"
case "$(uname -s)" in
  Darwin) host=darwin-x86_64 ;;
  Linux) host=linux-x86_64 ;;
  *) echo "Build the Android speech core on macOS or Linux." >&2; exit 1 ;;
esac
bin="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/$host/bin"
export CC_aarch64_linux_android="$bin/aarch64-linux-android26-clang"
export AR_aarch64_linux_android="$bin/llvm-ar"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$CC_aarch64_linux_android"
cargo build --locked --release --target aarch64-linux-android
out=target/aarch64-linux-android/release/libdorna.so
"$bin/llvm-readelf" -h "$out" | grep AArch64
for symbol in dorna_abi dorna_revision dorna_open dorna_speak dorna_close; do
  "$bin/llvm-nm" -D --defined-only "$out" | grep " T $symbol$"
done
