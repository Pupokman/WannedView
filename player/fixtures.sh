#!/bin/sh
set -eu
mkdir -p "$1"
for layout in rgb24 argb;do
  for scene in flat detail;do
    case "$scene" in
      flat) src="color=s=1280x720:r=25:d=2:c=navy,format=rgba,drawbox=x=330:y=40:w=500:h=200:c=white:t=fill,drawgrid=width=128:height=128:color=cyan@0.5,drawtext=text=WV%{n}:fontsize=90:fontcolor=red:x=5*n:y=300" ;;
      detail) src="testsrc2=s=1280x720:r=25:d=2,format=rgba,geq=r='r(X,Y)':g='g(X,Y)':b='b(X,Y)':a='mod(X+Y+N,256)'" ;;
    esac
    ffmpeg -y -loglevel error -f lavfi -i "$src" -threads 2 -c:v qtrle -pix_fmt "$layout" -g 12 "$1/$scene-$layout.mov"
  done
done
ffmpeg -y -v error -f lavfi -i "color=c=red:s=34x28:r=10:d=2" -c:v qtrle -pix_fmt rgb24 "$1/repeat.mov"
# ARGB edge cases. Keep 50 frames for the comparison harness.
ffmpeg -y -v error -f lavfi -i "color=c=black:s=1280x720:r=25:d=2,format=rgba,geq=r='mod(Y+N,256)':g='mod(Y+2*N,256)':b='mod(Y+3*N,256)':a='mod(Y+4*N,256)'" -threads 2 -c:v qtrle -pix_fmt argb -g 12 "$1/stripes-argb.mov"
ffmpeg -y -v error -f lavfi -i "testsrc2=s=642x358:r=25:d=2,format=rgba,drawgrid=width=23:height=13:color=cyan@0.5" -threads 2 -c:v qtrle -pix_fmt argb -g 12 "$1/grid-argb.mov"
ffmpeg -y -v error -f lavfi -i "color=c=blue:s=1920x1080:r=25:d=2,format=rgba,drawtext=text=WV%{n}:fontsize=90:fontcolor=red:x=5*n:y=300" -threads 2 -c:v qtrle -pix_fmt argb -g 12 "$1/title-argb.mov"
# 16-bit QTRLE exercises native-endian RGB555 conversion, deltas and literals.
ffmpeg -y -v error -f lavfi -i "testsrc2=s=1280x720:r=25:d=2" -threads 2 -c:v qtrle -pix_fmt rgb555be -g 12 "$1/motion-rgb555.mov"
ffmpeg -y -v error -f lavfi -i "testsrc=s=640x360:r=25:d=2" -threads 2 -c:v qtrle -pix_fmt rgb555be -g 1 "$1/chart-rgb555.mov"
