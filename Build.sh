#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
python3 Build/offline.py
unset CARGO_TARGET_DIR
export CARGO_HOME="$PWD/target/cargo-home"
export SDL_DIR="$PWD/target/SDL2-2.32.10/x86_64-w64-mingw32"
target=x86_64-pc-windows-gnu
cargo build --frozen --release --target "$target"
cp "target/$target/release/wannedview.exe" bundle/WannedView7.exe
chmod +x Build/avc-profile.sh
RUSTC_WRAPPER="$PWD/Build/avc-profile.sh" cargo build --manifest-path player/Cargo.toml --lib --frozen --release --target "$target"
rustc player/launcher.rs --edition 2021 --target "$target" -O -C strip=symbols -C panic=abort -o "player/target/$target/release/wannedmedia.exe"
rustc --edition 2021 Build/package.rs -o target/package
target/package --media
makensis -V2 WannedView.nsi
