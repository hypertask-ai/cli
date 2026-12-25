#!/bin/sh
# Builds one release asset into dist/. Runs on a GitHub-hosted runner of the target's own OS.
set -eu

[ $# -eq 1 ] || { echo "usage: $0 <release-asset>" >&2; exit 2; }
asset=$1
binary=hypertask

case "$asset" in
  hypertask-linux-x86_64)
    target=x86_64-unknown-linux-musl
    export CC_x86_64_unknown_linux_musl=musl-gcc
    export RUSTFLAGS="-C target-cpu=x86-64"
    ;;
  hypertask-linux-aarch64)
    target=aarch64-unknown-linux-musl
    export CC_aarch64_unknown_linux_musl=musl-gcc
    ;;
  hypertask-macos-x86_64) target=x86_64-apple-darwin ;;
  hypertask-macos-aarch64) target=aarch64-apple-darwin ;;
  hypertask-windows-x86_64.exe) target=x86_64-pc-windows-msvc; binary=hypertask.exe ;;
  *) echo "unknown release asset: $asset" >&2; exit 2 ;;
esac

repo_root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
cd "$repo_root"
rustup target add "$target"
cargo build --manifest-path rust/Cargo.toml --release --locked --target "$target"
mkdir -p dist
cp "rust/target/$target/release/$binary" "dist/$asset"
chmod 0755 "dist/$asset"

if [ "$asset" = hypertask-linux-x86_64 ]; then
  objdump -d "dist/$asset" > "rust/target/$asset.disassembly"
  if grep -q '%zmm' "rust/target/$asset.disassembly"; then
    echo "::error::$asset uses AVX-512 registers; baseline x86_64 is required" >&2
    exit 1
  fi
fi
