#!/usr/bin/env bash
# Train the CPU decoder on inputs distinct from the benchmark clips.
set -euo pipefail
cd "$(dirname "$0")/.."
host=$(rustc -vV | sed -n 's/^host: //p')
profdata="${LLVM_PROFDATA:-$(rustc --print sysroot)/lib/rustlib/$host/bin/llvm-profdata}"
D=$(mktemp -d)
trap 'rm -rf "$D"' EXIT
ffmpeg -loglevel error -y -f lavfi -i "testsrc2=s=1024x576:r=24:d=5,fade=in:d=0.75" -c:v libx264 -g 36 -bf 2 -threads 2 -pix_fmt yuv420p -f h264 "$D/motion.264"
ffmpeg -loglevel error -y -f lavfi -i "smptebars=s=1600x900:r=25:d=2" -c:v libx264 -threads 2 -pix_fmt yuv420p -f h264 "$D/bars.264"
ffmpeg -loglevel error -y -f lavfi -i "testsrc=s=640x352:r=24:d=2,noise=alls=7:allf=t" -c:v libx264 -profile:v baseline -g 24 -threads 2 -pix_fmt yuv420p -f h264 "$D/noise.264"
ffmpeg -loglevel error -y -f lavfi -i "testsrc2=s=768x432:r=24:d=2,noise=alls=15:allf=t" -c:v libx264 -profile:v main -crf 20 -x264-params slices=3 -threads 2 -pix_fmt yuv420p -f h264 "$D/multi.264"
ffmpeg -nostdin -loglevel error -y -f lavfi -i 'testsrc2=s=3584x2048:r=24,fade=in:d=0.4' -frames:v 24 -c:v libx264 -preset veryfast -g 12 -bf 3 -x264-params 'direct=temporal' -threads 3 -pix_fmt yuv420p -f h264 "$D/large.264"
mkdir -p "$D/raw"
rustc --edition 2021 -O player/codec/avc/src/lib.rs --crate-type rlib --crate-name rust_h264 --cfg 'feature="std"' --cfg 'feature="dev-internals"' -Cprofile-generate="$D/raw" -o "$D/librust_h264.rlib"
rustc --edition 2021 -O audit/train13.rs --extern rust_h264="$D/librust_h264.rlib" -Cprofile-generate="$D/raw" -o "$D/train"
for clip in "$D"/*.264; do "$D/train" "$clip"; done
"$profdata" merge -o Build/avc.profdata "$D/raw"
touch player/codec/avc/src/lib.rs
