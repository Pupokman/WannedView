#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
export RUSTC_WRAPPER="$PWD/Build/avc-profile.sh"
bash audit/test12.sh
export WV_LARGE_DIR="$PWD/player/target/large13"
bash audit/clips13.sh "$WV_LARGE_DIR"
export SDL_VIDEODRIVER=dummy SDL_AUDIODRIVER=dummy
cargo test --manifest-path player/Cargo.toml --lib --release --locked compare_large_13 -- --ignored --nocapture
