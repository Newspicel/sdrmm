#!/usr/bin/env sh
set -eu

root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
target=wasm32-unknown-unknown

if ! command -v cargo > /dev/null; then
  curl --proto '=https' --tlsv1.2 -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain none
  . "$HOME/.cargo/env"
fi

cargo build --manifest-path "$root/Cargo.toml" -p sdrmm-cps-web --release --target "$target"
built=$(cargo metadata --manifest-path "$root/Cargo.toml" --no-deps --format-version 1 |
  sed 's/.*"target_directory":"\([^"]*\)".*/\1/')
cp "$built/$target/release/sdrmm_cps_web.wasm" "$root/web/cps/"

pnpm --dir "$root/web" install --frozen-lockfile
pnpm --dir "$root/web" "${1:-build:cps}"
