set -eu
mkdir -p "$1"
cd "$1"
for pair in 'mjpeg mj.avi' 'rawvideo raw.avi' 'qtrle rle.mov' 'mjpeg mj.mov' 'libx264 av.mp4';do
 set -- $pair
 if [ "$1" = libx264 ];then ac=aac; else ac=pcm_s16le;fi
 ffmpeg -y -v error -f lavfi -i 'testsrc2=s=320x180:r=25:d=2' -f lavfi -i 'sine=r=48000:d=2' -ac 2 -c:a "$ac" -threads 2 -c:v "$1" -pix_fmt "$([ "$1" = rawvideo ] && echo bgr24 || ([ "$1" = qtrle ] && echo argb || echo yuv420p))" -g 10 "$2"
done
ffmpeg -y -v error -i mj.avi -an -c:v copy silent.avi
ffmpeg -y -v error -i av.mp4 -vn song.mp3
