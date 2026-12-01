#!/usr/bin/env sh
set -eu
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
cd "$ROOT"
if command -v cargo >/dev/null 2>&1; then
  echo "Building and starting the PC Finder Rust backend..."
  echo "Cargo is available, so the current source will be rebuilt before launch."
  echo "The first run may download Rust crate dependencies."
  exec cargo run --release --manifest-path "$ROOT/rust-backend/Cargo.toml"
fi
if [ -x "$ROOT/pc-finder-backend" ]; then
  exec "$ROOT/pc-finder-backend"
fi
echo "The Rust backend executable is missing and Cargo was not found." >&2
echo "Install Rust from https://rustup.rs/ or download a compiled PC Finder release." >&2
exit 1
