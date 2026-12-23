#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
rlib="${1:-$tmp/librust_h264.rlib}"
if [ -z "${1:-}" ]; then
  rustc --edition 2021 -O player/codec/avc/src/lib.rs --crate-type rlib --crate-name rust_h264 --cfg 'feature="std"' --cfg 'feature="dev-internals"' -Cprofile-use="$PWD/Build/avc.profdata" -o "$rlib"
fi
rustc --edition 2021 -O audit/check14.rs --extern rust_h264="$rlib" -o "$tmp/check"
sample(){
    echo "$1"
    ffmpeg -loglevel error -y -f lavfi -i "$2" -frames:v 18 -pix_fmt yuv420p -c:v libx264 -threads 2 -g 18 -x264-params "$3" "$tmp/clip.mp4"
    ffmpeg -loglevel error -y -i "$tmp/clip.mp4" -c:v copy -bsf:v h264_mp4toannexb -f h264 "$tmp/video.264"
    ffmpeg -loglevel error -y -threads 1 -i "$tmp/clip.mp4" -pix_fmt yuv420p -f rawvideo "$tmp/video.yuv"
    ffprobe -loglevel error -select_streams v:0 -show_entries packet=pos,size,pts -of csv=p=0 "$tmp/clip.mp4" > "$tmp/map.csv"
    "$tmp/check" "$tmp" 18
}
sample temporal4k 'testsrc2=s=3840x2160:r=30' 'direct=temporal:ref=4:bframes=3:b-adapt=0:b-pyramid=normal'
sample spatial4k 'testsrc2=s=3840x2160:r=30,fade=in:d=0.5' 'slices=4:direct=spatial:ref=3:bframes=3:b-adapt=0'
