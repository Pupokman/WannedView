"""Generate local playback fixtures and test offsets and seeks. FFmpeg is only used here.

Pass the path printed by cargo test --manifest-path player/Cargo.toml --lib
--release --no-run. Add bundle/Media to PATH on Windows. The optional 8K
fixtures need NVENC for AV1 and HEVC, libvpx for VP9 and a Vulkan Video driver.
"""
import argparse
import os
from pathlib import Path
import subprocess
import tempfile


def ff(*args):
    subprocess.run(["ffmpeg", "-hide_banner", "-nostdin", "-loglevel", "error",
                    "-n", *args], check=True)


def check(exe, clip, test, **options):
    env = {k: v for k, v in os.environ.items() if not k.startswith("WV_")}
    env.update(WV_INPUT=str(clip), **options)
    subprocess.run([exe, "native::tests::" + test, "--ignored", "--exact", "--nocapture"],
                   check=True, env=env, timeout=240)


def duration_test(exe, folder):
    video, audio = folder / "base.mp4", folder / "base.m4a"
    ff("-f", "lavfi", "-i", "color=black:s=128x128:r=120", "-t", "16", "-an",
       "-c:v", "libx264", "-threads", "2", "-preset", "ultrafast",
       "-g", "120", "-bf", "0", video)
    ff("-f", "lavfi", "-i", "anullsrc=channel_layout=stereo:sample_rate=48000",
       "-t", "16", "-c:a", "aac", audio)
    for suffix in ["mp4", "mkv"]:
        clip = folder / ("long4h." + suffix)
        ff("-stream_loop", "899", "-i", video, "-stream_loop", "899", "-i", audio,
           "-map", "0:v", "-map", "1:a", "-c", "copy", "-t", "14400", clip)
        check(exe, clip, "track_audit", WV_FULL_SCAN="1", WV_NEAR_END="1")


def eight_k(exe, folder):
    patterns = [
        ("hevc8k.mp4", "hevc_nvenc -profile:v main10 -preset p2 -pix_fmt p010le -g 12 -bf 2 -b:v 110M -tag:v hvc1"),
        ("av18k.mkv", "av1_nvenc -preset p2 -pix_fmt p010le -g 12 -b:v 100M"),
        ("vp98k.webm", "libvpx-vp9 -g 12 -b:v 70M -threads 16 -row-mt 1 -deadline realtime -cpu-used 8 -tile-columns 4 -lag-in-frames 0"),
    ]
    for filename, opts in patterns:
        clip = folder / filename
        fmt = "p010le" if "p010le" in opts else "nv12"
        ff("-f", "lavfi", "-i", "testsrc2=size=7680x4320:rate=24", "-frames:v", "48",
           "-c:v", *opts.split(), clip)
        # Up to 4.8 GB of temporary reference data for one clip at a time.
        with tempfile.TemporaryDirectory(dir=folder) as tmp:
            reference = Path(tmp) / "reference.yuv"
            ff("-i", clip, "-map", "0:v:0", "-pix_fmt", fmt, "-fps_mode", "passthrough",
               "-f", "rawvideo", reference)
            for test in ["measure_seek", "vulkan_web"]:
                check(exe, clip, test, WV_NV12=str(reference))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("test_exe", type=Path)
    parser.add_argument("--eight-k", action="store_true")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        duration_test(args.test_exe.resolve(), Path(tmp))
        if args.eight_k:
            eight_k(args.test_exe.resolve(), Path(tmp))
