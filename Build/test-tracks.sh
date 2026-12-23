#!/usr/bin/env bash
# Run in an empty temporary directory for the ignored integration tests.
set -e
printf '1\n00:00:00,150 --> 00:00:01,350\nПривет\n\n2\n00:00:02,000 --> 00:00:04,000\nПроверка\n' > a.srt
printf '1\n00:00:00,000 --> 00:00:05,000\nHello\n' > b.srt
ffmpeg -y -v error -f lavfi -i testsrc2=size=480x270:rate=24:duration=6 -f lavfi -i sine=frequency=430:duration=6:sample_rate=48000 -f lavfi -i sine=frequency=700:duration=6:sample_rate=44100 -i a.srt -i b.srt -map 0:v -map 1:a -map 2:a -map 3:s -map 4:s -c:v libx264 -bf 0 -g 24 -c:a aac -c:s mov_text -metadata:s:a:0 language=rus -metadata:s:a:1 language=eng -metadata:s:s:0 language=rus -metadata:s:s:1 language=eng multi.mp4
ffmpeg -y -v error -i multi.mp4 -map 0 -c:v copy -c:a:0 libopus -c:a:1 aac -c:s:0 srt -c:s:1 ass multi.mkv
ffmpeg -y -v error -i multi.mp4 -map 0:v -map 0:a:0 -c:v libx265 -x265-params pools=2:log-level=error:keyint=48:open-gop=0 -tag:v hvc1 -c:a copy hevc.mp4
ffmpeg -y -v error -i hevc.mp4 -map 0 -c copy hevc.mkv
ffmpeg -y -v error -i multi.mp4 -f lavfi -i 'aevalsrc=0.02*sin(400*2*PI*t)|0|0|0|0|0:s=48000:d=6:c=5.1' -map 0:v -map 1:a -c:v copy -c:a libopus surround.mkv
ffmpeg -loglevel error -y -i multi.mp4 -f lavfi -i 'aevalsrc=0.02*sin(400*2*PI*t)|0|0|0|0|0|0|0:s=48000:d=6:c=7.1' -map 0:v -map 1:a -c:v copy -c:a libopus surround71.mkv
