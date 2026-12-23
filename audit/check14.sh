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
    ffmpeg -loglevel error -y -f lavfi -i "$2" -frames:v 36 -pix_fmt yuv420p -c:v libx264 -threads 2 -g 18 -x264-params "$3" "$tmp/clip.mp4"
    ffmpeg -loglevel error -y -i "$tmp/clip.mp4" -c:v copy -bsf:v h264_mp4toannexb -f h264 "$tmp/video.264"
    ffmpeg -loglevel error -y -threads 1 -i "$tmp/clip.mp4" -pix_fmt yuv420p -f rawvideo "$tmp/video.yuv"
    ffprobe -loglevel error -select_streams v:0 -show_entries packet=pos,size,pts -of csv=p=0 "$tmp/clip.mp4" > "$tmp/map.csv"
    "$tmp/check" "$tmp"
}
sample P-only 'smptebars=s=768x432:r=30' 'bframes=0:weightp=0'
sample fractional-crop 'testsrc2=s=638x358:r=30' 'direct=spatial:bframes=5:b-adapt=0:ref=4'
sample moving-box 'smptebars=s=640x352:r=30,drawbox=x=192:y=20:w=162:h=148:c=blue:t=fill:enable=between(t\,0.20\,0.73)' 'bframes=3:direct=spatial:weightb=1'
sample temporal 'testsrc2=s=512x288:r=30' 'bframes=3:direct=temporal:ref=5'
sample slices 'testsrc2=s=768x432:r=30' 'slices=5:bframes=3:b-adapt=0'
sample weighted-fade 'testsrc2=s=448x256:r=30,fade=in:d=0.6' 'bframes=0:weightp=2'
sample noisy 'testsrc2=s=480x272:r=30,noise=alls=12:allf=t' 'bframes=3:direct=auto:ref=3'
