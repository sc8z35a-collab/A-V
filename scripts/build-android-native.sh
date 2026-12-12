#!/usr/bin/env bash
# Cross-compiles crates/tunnel-core for POCO F7 (Snapdragon 8s Gen 4 / arm64-v8a)
# and generates matching UniFFI Kotlin bindings into apps/android-companion.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ANDROID_HOME="${ANDROID_HOME:-/opt/android-sdk}"
NDK_VERSION="${NDK_VERSION:-28.2.13676358}"
NDK_DIR="${ANDROID_NDK_HOME:-${ANDROID_HOME}/ndk/${NDK_VERSION}}"

if [ ! -d "${NDK_DIR}" ]; then
  echo "ERROR: Android NDK not found at ${NDK_DIR}" >&2
  exit 1
fi

HOST_TAG="linux-x86_64"
case "$(uname -s)" in
  Darwin*) HOST_TAG="darwin-x86_64" ;;
esac

TOOLCHAIN="${NDK_DIR}/toolchains/llvm/prebuilt/${HOST_TAG}/bin"
API_LEVEL=31

export CC_aarch64_linux_android="${TOOLCHAIN}/aarch64-linux-android${API_LEVEL}-clang"
export AR_aarch64_linux_android="${TOOLCHAIN}/llvm-ar"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="${TOOLCHAIN}/aarch64-linux-android${API_LEVEL}-clang"

echo "[1/3] Building tunnel-core (release) for aarch64-linux-android (POCO F7 arm64-v8a)..."
cargo build \
  --manifest-path "${REPO_ROOT}/Cargo.toml" \
  -p tunnel-core \
  --release \
  --target aarch64-linux-android

SO_PATH="${REPO_ROOT}/target/aarch64-linux-android/release/libtunnel_core.so"
JNILIBS_DIR="${REPO_ROOT}/apps/android-companion/app/src/main/jniLibs/arm64-v8a"
KOTLIN_OUT="${REPO_ROOT}/apps/android-companion/app/src/main/java"

mkdir -p "${JNILIBS_DIR}" "${KOTLIN_OUT}"
cp "${SO_PATH}" "${JNILIBS_DIR}/libtunnel_core.so"
echo "[2/3] Installed ${JNILIBS_DIR}/libtunnel_core.so ($(du -h "${JNILIBS_DIR}/libtunnel_core.so" | cut -f1))"

echo "[3/3] Generating UniFFI Kotlin bindings from libtunnel_core.so..."
cargo run \
  --manifest-path "${REPO_ROOT}/Cargo.toml" \
  -p tunnel-core \
  --features bindgen-cli \
  --bin uniffi-bindgen \
  -- generate \
  --library "${SO_PATH}" \
  --language kotlin \
  --out-dir "${KOTLIN_OUT}"

echo "Done! Android native library and UniFFI Kotlin bindings are ready."
