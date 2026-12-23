#!/usr/bin/env bash
set -euo pipefail
dir="${1:?output directory}"
mkdir -p "$dir"
ffmpeg -v error -y -f lavfi -i testsrc2=s=1280x720:r=30:d=4 -f lavfi -i sine=r=48000:d=4 -ac 2 -c:a aac -c:v libx264 -pix_fmt yuv420p -g 60 -bf 3 -preset fast -threads 4 -x264-params slices=4 "$dir/1280x720.mp4"
for size in 2048x1080 2560x1440 3840x2160;do
 ffmpeg -loglevel error -y -f lavfi -i "testsrc2=s=$size:r=30:d=4" -f lavfi -i sine=r=48000:d=4 -ac 2 -c:a aac -c:v libx264 -pix_fmt yuv420p -g 60 -bf 3 -preset fast -threads 4 "$dir/$size.mp4"
done
