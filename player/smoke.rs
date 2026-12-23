use std::{fs, process::Command};
fn ff(args: &[&str]) {
    assert!(Command::new("ffmpeg")
        .args(["-v", "error"])
        .args(args)
        .status()
        .unwrap()
        .success());
}
fn check(file: &str, frames: u32, audio: bool) {
    let output = Command::new("timeout")
        .args(["10", "./viewer", file])
        .env("SDL_VIDEODRIVER", "dummy")
        .env("SDL_AUDIODRIVER", "dummy")
        .env("WV_SOFTWARE", "1")
        .output()
        .unwrap();
    let report = String::from_utf8_lossy(&output.stderr);
    if matches!(
        file,
        "fallback.mov" | "video.mkv" | "video.webm" | "video.avi" | "music.opus"
    ) {
        assert_eq!(output.status.code(), Some(1), "{file}: {report}");
        println!("{file} unsupported OK");
        return;
    }
    assert!(
        output.status.success()
            && report.contains(&format!("frames={frames} "))
            && report.contains("audio_blocks=0 ") != audio,
        "{file}: {report}"
    );
    let container = file.starts_with("qtrle-") || file == "motion.avi" || file.ends_with(".mp4");
    if container {
        assert!(report.contains("rust_container=true"), "{file}: {report}");
    }
    if file.starts_with("qtrle-") {
        assert!(report.contains("rust_qtrle=50 "), "{report}");
    }
    if file.ends_with(".mp4") {
        assert!(
            report.contains("rust_h264=50 ") && report.contains("rust_audio=true"),
            "{report}"
        );
    }
    if file == "motion.avi" {
        assert!(report.contains("rust_mjpeg=50"), "{report}")
    }
    if file.starts_with("music.") && !file.ends_with(".opus") {
        assert!(report.contains("rust_audio=true"), "{report}")
    }
    println!("{file} OK");
}
fn main() {
    let tmp = std::env::temp_dir().join(format!("wv-smoke-{}", std::process::id()));
    fs::create_dir(&tmp).unwrap();
    fs::copy("target/release/wannedmedia", tmp.join("viewer")).unwrap();
    let cwd = std::env::current_dir().unwrap();
    std::env::set_current_dir(&tmp).unwrap();
    let mp4 = "тест.mp4";
    ff(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc2=s=320x180:r=25:d=2",
        "-f",
        "lavfi",
        "-i",
        "sine=d=2",
        "-c:v",
        "libx264",
        "-c:a",
        "aac",
        mp4,
    ]);
    fs::write("тест.srt", "1\n00:00:00,000 --> 00:00:01,900\nПривет!\n").unwrap();
    check(mp4, 50, true);
    ff(&[
        "-i",
        mp4,
        "-c:v",
        "copy",
        "-ar",
        "48000",
        "-ac",
        "2",
        "-c:a",
        "aac",
        "stereo.mp4",
    ]);
    check("stereo.mp4", 50, true);
    for layout in ["rgb24", "argb", "rgb555be"] {
        let file = format!("qtrle-{layout}.mov");
        ff(&["-i", mp4, "-an", "-c:v", "qtrle", "-pix_fmt", layout, &file]);
        check(&file, 50, false);
    }
    // Damage the first chunk length. FFmpeg reads this MOV using packet bounds.
    let mut broken = fs::read("qtrle-rgb24.mov").unwrap();
    let data = broken.windows(4).position(|w| w == b"mdat").unwrap() + 4;
    broken[data..data + 4].fill(0);
    fs::write("fallback.mov", broken).unwrap();
    check("fallback.mov", 50, false);

    for (codec, path) in [
        ("libaom-av1", "video.mkv"),
        ("libvpx-vp9", "video.webm"),
        ("mpeg4", "video.avi"),
        ("mjpeg", "motion.avi"),
    ] {
        let mut args = vec!["-i", mp4, "-c:v", codec];
        if codec == "libaom-av1" {
            args.extend(["-cpu-used", "8"])
        }
        args.extend(["-an", path]);
        ff(&args);
        check(path, 50, false);
    }
    for ext in ["mp3", "flac", "wav", "ogg", "m4a", "opus"] {
        let path = format!("music.{ext}");
        ff(&["-i", mp4, "-vn", &path]);
        check(&path, 0, true)
    }
    for (codec, ext) in [
        ("alac", "alac.m4a"),
        ("mp2", "mp2"),
        ("adpcm_ima_wav", "adpcm.wav"),
        ("pcm_s16le", "caf"),
        ("pcm_s16be", "aiff"),
    ] {
        let file = format!("music.{ext}");
        ff(&["-i", mp4, "-vn", "-ac", "2", "-c:a", codec, &file]);
        check(&file, 0, true)
    }
    fs::write("broken.mp4", b"bad file").unwrap();
    assert_eq!(
        Command::new("timeout")
            .args(["5", "./viewer", "broken.mp4"])
            .env("SDL_VIDEODRIVER", "dummy")
            .output()
            .unwrap()
            .status
            .code(),
        Some(1)
    );
    std::env::set_current_dir(cwd).unwrap();
    fs::remove_dir_all(tmp).unwrap();
}
