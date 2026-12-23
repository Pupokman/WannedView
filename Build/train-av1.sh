#!/usr/bin/env bash
# Collect the AV1 branch counts on independent, generated material.
set -euo pipefail
cd "$(dirname "$0")/.."
host=$(rustc -vV | sed -n 's/^host: //p')
profdata="${LLVM_PROFDATA:-$(rustc --print sysroot)/lib/rustlib/$host/bin/llvm-profdata}"
D=$(mktemp -d)
trap 'rm -rf "$D"' EXIT
mkdir "$D/raw"
export WV_TRAIN_AV1="$D/raw"
export LLVM_PROFILE_FILE="$D/raw/%m-%p.profraw"
export RUSTC_WRAPPER="$PWD/Build/profile-av1.sh"
touch player/codec/rav1d/lib.rs player/library.rs
cargo test --offline --locked --manifest-path player/Cargo.toml --release --lib --no-run
for filter in "testsrc2=s=1280x720:r=24:d=2,fade=in:d=0.75" "testsrc2=s=640x960:r=24:d=2,noise=alls=10:allf=t" "smptebars=s=1536x864:r=24:d=1"; do
    ffmpeg -nostdin -v error -y -f lavfi -i "$filter" -c:v libaom-av1 -cpu-used 7 -row-mt 1 -threads 3 -crf 32 -g 15 -pix_fmt yuv420p "$D/train.webm"
    WV_INPUT="$D/train.webm" cargo test --offline --locked --manifest-path player/Cargo.toml --release --lib web_check -- --ignored --nocapture
done
"$profdata" merge -o Build/av1.profdata "$D/raw"
touch player/codec/rav1d/lib.rs player/library.rs
