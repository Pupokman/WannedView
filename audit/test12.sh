#!/usr/bin/env bash
set -eu
cd "$(dirname "$0")/../player"
export SDL_VIDEODRIVER=dummy SDL_AUDIODRIVER=dummy
export CARGO_TARGET_DIR="$PWD/target"
mkdir -p "$CARGO_TARGET_DIR"
export WV_CONTROL_CLIP="$CARGO_TARGET_DIR/fullhd12.mp4"
ffmpeg -v error -y -f lavfi -i 'testsrc2=s=1920x1080:r=30:d=12' -f lavfi -i 'sine=r=48000:d=12' -ac 2 -c:a aac -c:v libx264 -pix_fmt yuv420p -g 60 -bf 3 -preset fast -threads 4 "$WV_CONTROL_CLIP"
cargo test --lib --release --locked
cargo test --lib --release --locked compare_full_hd -- --ignored --nocapture
cargo test --lib --release --locked avc_controls -- --ignored --nocapture
cargo test --manifest-path codec/vulkan/Cargo.toml --lib --release --locked
export CARGO_MANIFEST_DIR="$PWD/codec/avc"
rustc --edition 2021 -O "$CARGO_MANIFEST_DIR/src/lib.rs" --crate-name rust_h264 --cfg 'feature="std"' --cfg 'feature="dev-internals"' --test -o target/check-avc
target/check-avc --test-threads=1 simd:: deblock:: skip_blend:: dpb::compact_direct cabac:: residual::flat_dequant nal::tests:: inter_pred::tests:: picture_sync::tests::
unset CARGO_MANIFEST_DIR
cargo build --release --locked --bin wannedmedia
rustc --edition 2021 smoke.rs -o target/smoke
target/smoke
