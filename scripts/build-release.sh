#!/bin/sh
# Build the two static release assets locally with the same images CI uses.
#
#   ./scripts/build-release.sh
#
# Outputs:
#   dist/t3-x86_64-unknown-linux-musl
#   dist/t3-aarch64-unknown-linux-musl
#   dist/SHA256SUMS
set -eu

cd "$(dirname "$0")/.."

for target in x86_64-unknown-linux-musl aarch64-unknown-linux-musl; do
  case "$target" in
    x86_64-*) image="x86_64-musl" ;;
    aarch64-*) image="aarch64-musl" ;;
  esac
  echo "Building $target…"
  docker run --rm \
    -v "$PWD":/home/rust/src:z \
    -w /home/rust/src \
    "messense/rust-musl-cross:${image}" \
    cargo build --release --target "$target"
done

mkdir -p dist
cp target/x86_64-unknown-linux-musl/release/t3 dist/t3-x86_64-unknown-linux-musl
cp target/aarch64-unknown-linux-musl/release/t3 dist/t3-aarch64-unknown-linux-musl
chmod 755 dist/t3-*
(
  cd dist
  sha256sum t3-* >SHA256SUMS
  cat SHA256SUMS
)
