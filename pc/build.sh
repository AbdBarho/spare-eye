#!/bin/sh
# Builds SpareEye/spareeye for Linux (see docs/build.md). Arguments go to cargo instead of "build --release".
set -e
cd "$(dirname "$0")"
tools=$PWD/../_buildtools/linux
export RUSTUP_HOME="$tools/rustup" CARGO_HOME="$tools/cargo"
export PATH="$tools/cargo/bin:$PATH"
export PKG_CONFIG="$tools/sysroot/usr/bin/pkgconf" LD_LIBRARY_PATH="$tools/sysroot/usr/lib/x86_64-linux-gnu"
export PKG_CONFIG_PATH="$LD_LIBRARY_PATH/pkgconfig" PKG_CONFIG_SYSROOT_DIR="$tools/sysroot"
export BINDGEN_EXTRA_CLANG_ARGS="-I$(gcc -print-file-name=include)"
if [ $# -gt 0 ]; then exec cargo "$@"; fi
cargo build --release
cp --remove-destination target/release/spareeye ../SpareEye/
