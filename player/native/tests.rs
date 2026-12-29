use super::*;
use std::process::Command;

struct Scratch(std::path::PathBuf);
impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("wv-{}-{}", name, std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    fn clip(&self, name: &str, video: &str, layout: &str, audio: &str) -> std::path::PathBuf {
        let path = self.0.join(name);
        assert!(Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=162x92:r=25:d=1",
                "-f",
                "lavfi",
                "-i",
                "sine=r=48000:d=1",
                "-ac",
                "2",
                "-c:a",
                audio,
                "-threads",
                "1",
                "-c:v",
                video,
                "-pix_fmt",
                layout,
                "-g",
                "6"
            ])
            .arg(&path)
            .status()
            .unwrap()
            .success());
        path
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn expected(path: &Path, args: &[&str]) -> Vec<u8> {
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(args)
        .arg("-")
        .output()
        .unwrap();
    assert!(out.status.success());
    out.stdout
}
fn snapshot(v: &Track) -> Vec<u8> {
    let Track::Video(v) = v else { unreachable!() };
    match v.pixels() {
        Pixels::Yuv(y, u, v) => [y, u, v].concat(),
        Pixels::Pitched(planes) => {
            let mut pixels = Vec::new();
            for (i, (data, pitch)) in planes.into_iter().enumerate() {
                let width = v.w as usize >> usize::from(i != 0);
                for row in data.chunks_exact(pitch) {
                    pixels.extend_from_slice(&row[..width]);
                }
            }
            pixels
        }
        Pixels::Rle(data, _) | Pixels::Jpeg(data) => data.to_vec(),
        Pixels::Bitmap(data, b, pitch) => data
            .chunks_exact(pitch)
            .flat_map(|r| &r[..b * v.w as usize])
            .copied()
            .collect(),
    }
}
#[test]
fn timelines_and_samples() {
    let temp = Scratch::new("native-timeline");
    for (name, codec, pix, audio) in [
        ("РєР»РёРї.mov", "qtrle", "argb", "pcm_s16le"),
        ("rgb.mov", "qtrle", "rgb24", "pcm_s16be"),
        ("jpeg.mov", "mjpeg", "yuvj420p", "pcm_s16le"),
        ("jpeg.avi", "mjpeg", "yuvj420p", "pcm_s16le"),
        ("bgr.avi", "rawvideo", "bgr24", "pcm_s16le"),
        ("bgra.avi", "rawvideo", "bgra", "pcm_s16le"),
    ] {
        let file = temp.clip(name, codec, pix, audio);
        let (video, sound) = open(&file).unwrap_or_else(|| panic!("cannot open {name}"));
        let mut v = Track::Video(video);
        let mut a = Track::Audio(sound.unwrap());
        assert_eq!((v.duration(), a.duration()), (1., 1.));
        let mut pts = 0.;
        let mut frames = Vec::new();
        for i in 0..25 {
            assert_eq!(v.read(&mut pts), 1);
            assert!((pts - i as f64 / 25.).abs() < 1e-8);
            frames.push(snapshot(&v));
        }
        assert_eq!(v.read(&mut pts), 0);
        if codec != "mjpeg" {
            let reference = expected(&file, &["-an", "-f", "rawvideo", "-pix_fmt", pix]);
            assert!(reference == frames.concat(), "pixel mismatch for {name}");
        } else {
            // The preview and compatibility paths both use zune-jpeg, whose
            // chroma interpolation differs from FFmpeg. Check compressed data.
            let packets = expected(&file, &["-an", "-c:v", "copy", "-f", "mjpeg"]);
            let Track::Video(v) = &mut v else {
                unreachable!()
            };
            let mut pos = 0;
            for e in &v.index.entries {
                let mut buf = vec![0; e.size as usize];
                at(&mut v.file, e.offset, &mut buf).unwrap();
                assert!(buf == packets[pos..pos + buf.len()]);
                pos += buf.len();
            }
            assert_eq!(pos, packets.len());
        }
        for k in [17, 6, 0, 24, 1, 13, 4] {
            let t = k as f64 / 25.;
            v.seek(t);
            loop {
                assert_eq!(v.read(&mut pts), 1);
                if pts + 1e-7 >= t {
                    break;
                }
            }
            assert!(snapshot(&v) == frames[k], "bad seek {name} {k}");
        }
        let pcm = expected(&file, &["-vn", "-f", "s16le", "-acodec", "pcm_s16le"]);
        for k in [0, 48001, 1023, 12288, 12001, 47999, 2] {
            a.seek(k as f64 / 48000.);
            let mut pos = 4 * k.min(48000);
            loop {
                let rc = a.read(&mut pts);
                if rc == 0 {
                    break;
                }
                assert_eq!(rc, 1);
                assert!((pts - pos as f64 / 192000.).abs() < 1e-7);
                let Track::Audio(a) = &mut a else {
                    unreachable!()
                };
                let block = a.samples(100);
                assert!(
                    !block.is_empty() && block == &pcm[pos..pos + block.len()],
                    "sample mismatch {name}"
                );
                pos += block.len();
            }
            assert_eq!(pos, pcm.len());
        }
    }
}
#[test]
fn malformed_tables_and_indices() {
    let temp = Scratch::new("native-bad");
    for (name, codec, pix, tag, offset) in [
        ("bad.mov", "qtrle", "argb", b"stco", 12),
        ("bad2.mov", "qtrle", "argb", b"stsz", 12),
        ("bad.avi", "mjpeg", "yuvj420p", b"idx1", 16),
    ] {
        let path = temp.clip(name, codec, pix, "pcm_s16le");
        let mut bytes = std::fs::read(&path).unwrap();
        assert!(open(&path).is_some());
        // The first MOV table belongs to video. A broken optional audio
        // table is covered separately and must no longer reject the movie.
        let start = bytes.windows(4).position(|p| p == tag).unwrap() + offset;
        bytes[start..start + 4].fill(255);
        std::fs::write(&path, &bytes).unwrap();
        assert!(open(&path).is_none());
        for n in [0, 8, 13, 32, bytes.len() / 2, bytes.len() - 1] {
            std::fs::write(&path, &bytes[..n]).unwrap();
            assert!(open(&path).is_none())
        }
    }
}

#[test]
fn avc_display_order_and_aac() {
    let dir = Scratch::new("avc");
    for profile in ["baseline", "main", "high"] {
        let path = dir.0.join(format!("{profile}.mp4"));
        assert!(Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=322x182:r=25:d=2",
                "-f",
                "lavfi",
                "-i",
                "sine=r=48000:d=2",
                "-ac",
                "2",
                "-c:a",
                "aac",
                "-threads",
                "1",
                "-c:v",
                "libx264",
                "-profile:v",
                profile,
                "-g",
                "15",
                "-bf",
                if profile == "baseline" { "0" } else { "3" },
                "-pix_fmt",
                "yuv420p"
            ])
            .arg(&path)
            .status()
            .unwrap()
            .success());
        let (v, a) = open(&path).expect(profile);
        let mut video = Track::Video(v);
        let mut audio = Track::Audio(a.unwrap());
        let reference = expected(&path, &["-an", "-f", "rawvideo", "-pix_fmt", "yuv420p"]);
        let stride = 322 * 182 * 3 / 2;
        assert_eq!(reference.len(), 50 * stride);
        let mut pts = 0.;
        for i in 0..50 {
            assert_eq!(video.read(&mut pts), 1, "{profile} {i}");
            assert!((pts - i as f64 / 25.).abs() < 1e-7);
            let frame = snapshot(&video);
            let mismatch = frame
                .iter()
                .zip(&reference[i * stride..])
                .filter(|(a, b)| a != b)
                .count();
            assert_eq!(mismatch, 0, "{profile} frame {i}");
        }
        assert_eq!(video.read(&mut pts), 0);
        for i in [49, 15, 18, 0, 2, 35, 12] {
            video.seek(i as f64 / 25.);
            loop {
                assert_eq!(video.read(&mut pts), 1);
                if pts + 1e-7 >= i as f64 / 25. {
                    break;
                }
            }
            assert!(
                snapshot(&video) == reference[i * stride..(i + 1) * stride],
                "seek {i}"
            );
        }
        let pcm = expected(&path, &["-vn", "-f", "s16le"]);
        let mut output = Vec::new();
        while audio.read(&mut pts) == 1 {
            assert!((pts - output.len() as f64 / 192000.).abs() < 1e-7);
            let Track::Audio(a) = &mut audio else {
                unreachable!()
            };
            output.extend_from_slice(a.samples(100));
        }
        assert_eq!(output.len(), 96000 * 4);
        let mse = output
            .chunks_exact(2)
            .zip(pcm.chunks_exact(2))
            .map(|(a, b)| {
                (i16::from_le_bytes([a[0], a[1]]) as f64 - i16::from_le_bytes([b[0], b[1]]) as f64)
                    .powi(2)
            })
            .sum::<f64>()
            / 192000.;
        println!("{profile} matched 50 frames, AAC RMSE {}", mse.sqrt());
        assert!(mse < 16.);
        for sample in [22222, 56789, 0, 95999, 1024] {
            audio.seek(sample as f64 / 48000.);
            assert_eq!(audio.read(&mut pts), 1);
            assert!((pts - sample as f64 / 48000.).abs() < 1e-7);
            let Track::Audio(a) = &mut audio else {
                unreachable!()
            };
            let b = a.samples(100);
            // AAC perceptual noise substitution uses a stateful pseudo-random
            // sequence. Check sample position above and waveform error separately.
            let dst = &output[sample * 4..sample * 4 + b.len()];
            let rms = (b
                .chunks_exact(2)
                .zip(dst.chunks_exact(2))
                .map(|(x, y)| {
                    (i16::from_le_bytes([x[0], x[1]]) as f64
                        - i16::from_le_bytes([y[0], y[1]]) as f64)
                        .powi(2)
                })
                .sum::<f64>()
                / (b.len() / 2) as f64)
                .sqrt();
            println!("seek {sample} error {rms}");
            assert!(rms < 4.0);
        }
    }
}

#[test]
fn aac_silence_between_packets_and_seek() {
    let tmp = Scratch::new("aac-gap");
    let file = tmp.clip("gap.mp4", "libx264", "yuv420p", "aac");
    let (_, audio) = open(&file).unwrap();
    let mut audio = audio.unwrap();
    let Sound::Packet(dec) = &audio.coding else {
        panic!()
    };
    let delay = dec.delay();
    let hole = audio.index.entries[12].tick - delay;
    let len = 2776;
    let original = audio.index.end - delay;
    for entry in &mut audio.index.entries[12..] {
        entry.tick += len;
    }
    audio.index.end += len;
    let mut track = Track::Audio(audio);
    let mut pts = 0.;
    let mut at = 0;
    let mut silent = 0;
    while track.read(&mut pts) == 1 {
        assert_eq!((pts * 48000.).round() as u64, at);
        let Track::Audio(a) = &mut track else {
            unreachable!()
        };
        let block = a.samples(100);
        let frames = block.len() as u64 / 4;
        assert!((1..=1024).contains(&frames));
        if (hole..hole + len).contains(&at) {
            assert!(block.iter().all(|&b| b == 0));
            silent += frames;
        }
        at += frames;
    }
    assert_eq!(silent, len);
    assert_eq!(at, original + len);
    for start in [hole + len - 1, hole, hole + 1050, hole + len, hole - 1] {
        track.seek(start as f64 / 48000.);
        assert_eq!(track.read(&mut pts), 1);
        assert_eq!((pts * 48000.).round() as u64, start);
        let Track::Audio(a) = &mut track else {
            unreachable!()
        };
        let block = a.samples(100);
        if (hole..hole + len).contains(&start) {
            assert_eq!(block.len() as u64, 4 * (hole + len - start).min(1024));
            assert!(block.iter().all(|&b| b == 0));
        } else if start == hole + len {
            assert!(block.iter().any(|&b| b != 0));
        }
    }
}

#[test]
fn damaged_optional_audio_does_not_hide_video() {
    let tmp = Scratch::new("optional-audio");
    for (name, video, layout, audio) in [
        ("test.mov", "qtrle", "argb", "pcm_s16le"),
        ("test.mp4", "libx264", "yuv420p", "aac"),
    ] {
        let path = tmp.clip(name, video, layout, audio);
        let original = std::fs::read(&path).unwrap();
        assert!(open(&path).unwrap().1.is_some());
        for (tag, offset) in [(b"stsz", 12), (b"stco", 12), (b"stsd", 16)] {
            let mut data = original.clone();
            let start = data.windows(4).rposition(|p| p == tag).unwrap() + offset;
            data[start..start + 4].fill(255);
            std::fs::write(&path, data).unwrap();
            let (v, a, tracks) = open_mode(&path, false).unwrap();
            assert!(a.is_none() && tracks.audio_unavailable);
            assert_eq!(Track::Video(v).read(&mut 0.), 1);
        }
    }
}

#[test]
fn broken_aac_packet_recovers_without_repeating_audio() {
    let tmp = Scratch::new("aac-bad-packet");
    let path = tmp.clip("bad.mp4", "libx264", "yuv420p", "aac");
    let mut bytes = std::fs::read(&path).unwrap();
    let (_, audio) = open(&path).unwrap();
    let audio = audio.unwrap();
    let Sound::Packet(dec) = &audio.coding else {
        panic!()
    };
    let hole = audio.index.entries[12].tick - dec.delay();
    let end = audio.index.end - dec.delay();
    // ID_END with no channel elements, both isolated and in a burst.
    let damage = |bytes: &mut [u8], i: usize| {
        let e = &audio.index.entries[i];
        bytes[e.offset as usize..e.offset as usize + e.size as usize].fill(0xff);
    };
    damage(&mut bytes, 12);
    std::fs::write(&path, &bytes).unwrap();
    let mut track = Track::Audio(open(&path).unwrap().1.unwrap());
    let mut pts = 0.;
    let mut at = 0;
    loop {
        match track.read(&mut pts) {
            0 => break,
            1 => {}
            other => panic!("read failed {other}"),
        }
        let Track::Audio(a) = &mut track else {
            unreachable!()
        };
        let block = a.samples(100);
        assert_eq!((pts * 48000.).round() as u64, at);
        if at == hole {
            assert_eq!(block.len(), 4096);
            assert!(block.iter().all(|&b| b == 0));
        } else if at == hole + 1024 || at + 1024 == hole {
            assert!(block.iter().any(|&b| b != 0));
        }
        at += block.len() as u64 / 4;
    }
    assert_eq!(at, end);
    track.seek((hole + 321) as f64 / 48000.);
    assert_eq!(track.read(&mut pts), 1);
    let Track::Audio(a) = &mut track else {
        unreachable!()
    };
    assert_eq!(a.samples(100), vec![0; (1024 - 321) * 4]);
    drop(track);
    damage(&mut bytes, 13);
    damage(&mut bytes, 14);
    std::fs::write(&path, &bytes).unwrap();
    let mut track = Track::Audio(open(&path).unwrap().1.unwrap());
    track.seek(hole as f64 / 48000.);
    for expected in [1, 1, -1] {
        assert_eq!(track.read(&mut pts), expected);
    }
    track.seek((hole + 7 * 1024) as f64 / 48000.);
    assert_eq!(track.read(&mut pts), 1);
    let Track::Audio(a) = &mut track else {
        unreachable!()
    };
    assert!(a.samples(100).iter().any(|&b| b != 0));
}

#[test]
fn damaged_avc() {
    let tmp = Scratch::new("bad-avc");
    let path = tmp.clip("bad.mp4", "libx264", "yuv420p", "aac");
    let (v, _) = open(&path).unwrap();
    let orig = std::fs::read(&path).unwrap();
    let mut data = orig.clone();
    let start = v.index.entries[0].offset as usize;
    data[start..start + 4].fill(255);
    std::fs::write(&path, &data).unwrap();
    assert_eq!(Track::Video(open(&path).unwrap().0).read(&mut 0.), -1);
    for (tag, off) in [(b"avcC", 4), (b"esds", 8), (b"ctts", 12)] {
        let mut data = orig.clone();
        let i = data.windows(4).rposition(|x| x == tag).unwrap() + off;
        data[i..i + 4].fill(255);
        std::fs::write(&path, &data).unwrap();
        if tag == b"esds" {
            // This descriptor belongs to AAC. Corrupting it must leave
            // the independent AVC stream usable.
            let (v, a, tracks) = open_mode(&path, false).unwrap();
            assert!(a.is_none() && tracks.audio_unavailable);
            assert_eq!(Track::Video(v).read(&mut 0.), 1);
        } else {
            assert!(open(&path).is_none());
        }
    }
}

#[test]
fn avc_worker_seek_and_cancellation() {
    let dir = Scratch::new("worker");
    let path = dir.0.join("threaded.mp4");
    assert!(Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=640x360:r=25:d=1",
            "-an",
            "-threads",
            "2",
            "-c:v",
            "libx264",
            "-g",
            "8",
            "-bf",
            "3"
        ])
        .arg(&path)
        .status()
        .unwrap()
        .success());
    let reference = expected(&path, &["-an", "-f", "rawvideo", "-pix_fmt", "yuv420p"]);
    let stride = 640 * 360 * 3 / 2;
    assert_eq!(reference.len(), 25 * stride);
    let mut pts = 0.;
    let mut v = Track::Video(open(&path).unwrap().0);
    for i in 0..25 {
        assert_eq!(v.read(&mut pts), 1);
        assert_eq!((pts * 25.).round() as usize, i);
        assert!(snapshot(&v) == reference[i * stride..(i + 1) * stride]);
    }
    assert_eq!(v.read(&mut pts), 0);
    for i in [12, 24, 0, 17, 8, 1, 15, 0] {
        v.seek(i as f64 / 25.);
        loop {
            assert_eq!(v.read(&mut pts), 1);
            if pts + 0.00001 >= i as f64 / 25. {
                break;
            }
        }
        assert!(snapshot(&v) == reference[i * stride..(i + 1) * stride]);
        // Give the worker time to block on send, as it would during pause.
        std::thread::sleep(std::time::Duration::from_millis(40));
    }
    // Emulate a lost surface at a non-key frame. Restore the currently
    // displayed frame, a queued frame, and then continue normal playback.
    for i in [6, 7, 8, 15, 19, 0] {
        let Track::Video(video) = &mut v else {
            unreachable!()
        };
        video.next = i + 2;
        let mut shown = false;
        video
            .recover(i, i + 2, |pixels| {
                let Pixels::Yuv(y, u, v) = pixels else {
                    unreachable!()
                };
                shown = true;
                assert!([y, u, v].concat() == reference[i * stride..(i + 1) * stride]);
                true
            })
            .unwrap();
        assert!(shown);
        assert!(snapshot(&v) == reference[(i + 1) * stride..(i + 2) * stride]);
        assert_eq!(v.read(&mut pts), 1);
        assert_eq!((pts * 25.).round() as usize, i + 2);
        assert!(snapshot(&v) == reference[(i + 2) * stride..(i + 3) * stride]);
    }
    // The display worker must carry dimensions with each frame even
    // during resize. A seek discards queued scaled pictures and resets
    // decoding in the requested display order.
    let mut scaled = Track::Video(open(&path).unwrap().0);
    let mut scaler = crate::scale420::Scaler::default();
    let mut sizes = Vec::new();
    for i in 0..25 {
        let Track::Video(video) = &scaled else {
            unreachable!()
        };
        match i {
            0 => video.set_software_target(160, 90, false),
            6 => video.set_software_target(320, 180, false),
            14 => video.set_software_target(0, 0, false),
            _ => {}
        }
        assert_eq!(scaled.read(&mut pts), 1);
        assert_eq!((pts * 25.).round() as usize, i);
        let Track::Video(video) = &scaled else {
            unreachable!()
        };
        let (dw, dh) = video.prepared_size().unwrap_or((640, 360));
        sizes.push((dw, dh));
        let pixels = &reference[i * stride..(i + 1) * stride];
        let (y, uv) = pixels.split_at(640 * 360);
        let (u, v) = uv.split_at(320 * 180);
        let mut expected = Vec::new();
        for (plane, div) in [(y, 1), (u, 2), (v, 2)] {
            expected.extend_from_slice(
                scaler
                    .plane(
                        plane,
                        640 / div,
                        360 / div,
                        dw as usize / div,
                        dh as usize / div,
                    )
                    .unwrap(),
            );
        }
        assert_eq!(snapshot(&scaled), expected);
    }
    assert_eq!(sizes[0], (160, 90));
    assert!(sizes.contains(&(320, 180)));
    assert_eq!(sizes[24], (640, 360));
    for i in [0, 16, 8] {
        let Track::Video(video) = &scaled else {
            unreachable!()
        };
        video.set_software_target(160, 90, false);
        scaled.seek(i as f64 / 25.);
        assert_eq!(scaled.read(&mut pts), 1);
        let Track::Video(video) = &scaled else {
            unreachable!()
        };
        assert_eq!(video.prepared_size(), Some((160, 90)));
    }
    drop(v);
}

// Keep memory use independent of clip length. Compare all three planes
// incrementally rather than collecting a gigabyte of raw frames.
#[test]
#[ignore = "needs WV_CONTROL_CLIP, run separately"]
fn compare_full_hd() {
    use std::process::Stdio;
    let path = std::path::PathBuf::from(std::env::var_os("WV_CONTROL_CLIP").unwrap());
    let (mut v, _) = open(&path).unwrap();
    assert_eq!((v.w, v.h), (1920, 1080));
    let mut decoder = Command::new("ffmpeg")
        .args(["-v", "error", "-threads", "1", "-i"])
        .arg(&path)
        .args(["-an", "-pix_fmt", "yuv420p", "-f", "rawvideo", "-"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut pipe = decoder.stdout.take().unwrap();
    let mut expected = vec![0u8; 1920 * 1080];
    let mut pts = 0.;
    for i in 0..360 {
        assert_eq!(v.read(&mut pts), Some(1));
        assert!((pts - i as f64 / 30.).abs() < 1e-7);
        let Pixels::Yuv(y, u, v) = v.pixels() else {
            unreachable!()
        };
        for plane in [y, u, v] {
            let data = &mut expected[..plane.len()];
            pipe.read_exact(data).unwrap();
            assert!(data == plane, "first mismatch in frame {i}");
        }
    }
    assert_eq!(v.read(&mut pts), Some(0));
    assert_eq!(pipe.read(&mut expected).unwrap(), 0);
    assert!(decoder.wait().unwrap().success());
}
#[test]
#[ignore = "needs WV_LARGE_DIR and ffmpeg"]
fn compare_large_13() {
    use std::process::Stdio;
    let dir = std::path::PathBuf::from(std::env::var_os("WV_LARGE_DIR").unwrap());
    for (w, h) in [(1280, 720), (2048, 1080), (2560, 1440), (3840, 2160)] {
        let path = dir.join(format!("{w}x{h}.mp4"));
        let (mut v, _) = open(&path).unwrap();
        assert_eq!((v.w, v.h), (w, h));
        let mut decoder = Command::new("ffmpeg")
            .args(["-v", "error", "-threads", "1", "-i"])
            .arg(&path)
            .args(["-an", "-pix_fmt", "yuv420p", "-f", "rawvideo", "-"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut pipe = decoder.stdout.take().unwrap();
        let mut expected = vec![0u8; (w * h) as usize];
        let mut pts = 0.;
        let mut saved = Vec::new();
        for i in 0..120 {
            assert_eq!(v.read(&mut pts), Some(1));
            assert!((pts - i as f64 / 30.).abs() < 1e-7);
            let Pixels::Yuv(y, u, v) = v.pixels() else {
                unreachable!()
            };
            if matches!(i, 0 | 5 | 63) {
                saved.push((i, [y, u, v].concat()));
            }
            for plane in [y, u, v] {
                let data = &mut expected[..plane.len()];
                pipe.read_exact(data).unwrap();
                assert!(data == plane, "first mismatch in frame {i}");
            }
        }
        assert_eq!(v.read(&mut pts), Some(0));
        assert_eq!(pipe.read(&mut expected).unwrap(), 0);
        assert!(decoder.wait().unwrap().success());
        let mut track = Track::Video(v);
        for (i, expected) in saved.into_iter().rev() {
            let t = i as f64 / 30.;
            track.seek(t);
            loop {
                assert_eq!(track.read(&mut pts), 1);
                if pts + 1e-7 >= t {
                    break;
                }
            }
            assert!((pts - t).abs() < 1e-7);
            assert!(snapshot(&track) == expected, "seek {w}x{h} frame {i}");
        }
        println!("{w}x{h} 120 YUV420 frames, PTS, EOF, 3 seeks OK");
    }
}

#[test]
fn vulkan_profile_limits() {
    use gpu_video::profiles::*;
    assert_eq!(PROFILES.iter().filter(|p| p.playable()).count(), 9);
    for profile in PROFILES {
        let c = Limits {
            profile,
            min: [64, 64],
            max: [3840, 2160],
            dpb_slots: 5,
            active_refs: 4,
        };
        assert!(c.fits(1920, 1088, 4));
        assert!(!c.fits(1920, 1088, 5));
        assert!(!c.fits(4096, 2160, 1));
        assert!(!c.fits(32, 64, 1));
        if !profile.avc() {
            assert!(open(profile, 1920, 1088, 3).is_none());
        }
    }
    assert_eq!(Profile::HevcMain10.bits(), 10);
    assert_eq!(Profile::Av1Main10.bits(), 10);
    assert_eq!(Profile::Vp9Profile0.bits(), 8);
}
#[test]
#[ignore = "run on a Vulkan host or with an explicit software ICD"]
fn vulkan_probe() {
    let list = gpu_video::profiles::inventory().expect("Vulkan 1.3 loader and ICD required");
    assert!(!list.is_empty());
    eprintln!("Vulkan inventory {list:?}");
    if list
        .iter()
        .all(|(_, profiles)| profiles.iter().all(|p| !p.profile.avc()))
    {
        let path = std::path::PathBuf::from(std::env::var_os("WV_CONTROL_CLIP").unwrap());
        let mut v = open(&path).unwrap().0;
        assert!(!v.try_vulkan());
        for n in 0..360 {
            let mut pts = 0.;
            assert_eq!(v.read(&mut pts), Some(1));
            assert_eq!(pts, n as f64 / 30.);
        }

        eprintln!("No hardware AVC, automatic Rust recovery 360/360");
    }
}
#[test]
#[ignore = "requires Vulkan Video AVC hardware and long.mp4"]
fn vulkan_avc_roundtrip() {
    let path = std::path::PathBuf::from(std::env::var_os("WV_CONTROL_CLIP").unwrap());
    let mut gpu = open(&path).unwrap().0;
    assert!(gpu.try_vulkan(), "No AVC hardware");
    let mut gpu = Track::Video(gpu);
    let mut reference = Track::Video(open(&path).unwrap().0);
    for (start, count) in [(0, 360), (180, 30), (0, 30)] {
        if count < 360 {
            for t in [&mut gpu, &mut reference] {
                t.seek(start as f64 / 30.);
            }
        }
        for n in start..start + count {
            let (mut a, mut b) = (0., 0.);
            assert_eq!(gpu.read(&mut a), 1);
            assert_eq!(reference.read(&mut b), 1);
            assert_eq!(a, b);
            assert_eq!(a, n as f64 / 30.);
            let Track::Video(ref mut v) = gpu else {
                unreachable!()
            };
            let hw =
                v.vk.as_mut()
                    .expect("unexpected fallback")
                    .current
                    .take()
                    .unwrap();
            let Track::Video(ref cpu) = reference else {
                unreachable!()
            };
            let Pixels::Yuv(y, u, v) = cpu.pixels() else {
                unreachable!()
            };
            let (yy, uv) = hw.frame.split_at(y.len());
            assert!(
                yy == y && uv.iter().step_by(2).eq(u) && uv[1..].iter().step_by(2).eq(v),
                "frame {n}"
            );
        }
    }
}

#[test]
fn avc_pixel_matrix() {
    let dir = Scratch::new("avc-matrix");
    for (case, pattern, profile, extra) in [
        ("bars", "smptebars=s=640x360", "high", "bframes=3:weightp=2"),
        (
            "moving",
            "testsrc2=s=638x354",
            "high",
            "bframes=4:ref=4:weightp=2",
        ),
        (
            "grain",
            "testsrc2=s=352x288,noise=alls=36:allf=t",
            "main",
            "bframes=2:weightb=0",
        ),
        (
            "fade",
            "testsrc2=s=482x274,fade=t=in:d=1,fade=t=out:st=1:d=1",
            "high",
            "bframes=3:weightp=2",
        ),
        ("slices", "testsrc2=s=320x192", "main", "slices=3:bframes=2"),
        (
            "baseline",
            "testsrc2=s=254x190",
            "baseline",
            "cabac=0:bframes=0",
        ),
        ("intra", "testsrc=s=352x240", "high", "keyint=1"),
        (
            "cuts",
            "testsrc2=s=416x240,negate=enable='between(t,0.5,1.2)'",
            "high",
            "keyint=12:bframes=3",
        ),
    ] {
        let path = dir.0.join(format!("{case}.mp4"));
        assert!(Command::new("ffmpeg")
            .args([
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                pattern,
                "-frames:v",
                "50",
                "-an",
                "-pix_fmt",
                "yuv420p",
                "-threads",
                "2",
                "-c:v",
                "libx264",
                "-profile:v",
                profile,
                "-x264-params",
                extra
            ])
            .arg(&path)
            .status()
            .unwrap()
            .success());
        let mut video = Track::Video(open(&path).unwrap_or_else(|| panic!("open {case}")).0);
        let reference = expected(&path, &["-an", "-pix_fmt", "yuv420p", "-f", "rawvideo"]);
        let mut pts = 0.;
        for (i, bytes) in reference.chunks_exact(reference.len() / 50).enumerate() {
            assert_eq!(video.read(&mut pts), 1, "{case} frame {i}");
            assert!(
                (pts - i as f64 / 25.).abs() < 1e-7,
                "{case} frame {i} pts {pts}"
            );
            let data = snapshot(&video);
            assert!(
                data == bytes,
                "{case} frame {i} mismatch at {:?}",
                data.iter().zip(bytes).position(|(a, b)| a != b)
            );
        }
        assert_eq!(video.read(&mut pts), 0);
        eprintln!("{case} 50/50");
    }
}

#[test]
#[ignore = "WV_INPUT points to a local Matroska/WebM fixture"]
fn web_check() {
    use std::io::Write;
    let path = std::path::PathBuf::from(std::env::var_os("WV_INPUT").unwrap());
    let out = std::env::var_os("WV_DUMP").map(std::path::PathBuf::from);
    let mut yuv = out
        .as_ref()
        .map(|p| std::io::BufWriter::new(File::create(p.with_extension("yuv")).unwrap()));
    let mut pcm = out
        .as_ref()
        .map(|p| std::io::BufWriter::new(File::create(p.with_extension("pcm")).unwrap()));
    let started = std::time::Instant::now();
    let (mut v, a) = open(&path).expect("Matroska index");
    let mut first = 0.;
    let mut pts = 0.;
    let mut prev = -1.;
    let mut frames = 0;
    let mut check = vec![];
    let length = v.index.seconds(v.index.end);
    let count = v.index.entries.len();
    eprintln!(
        "size={}x{} video={} packets={} keys={} first={}",
        v.w,
        v.h,
        length,
        count,
        v.index.entries.iter().filter(|e| e.key).count(),
        v.index.entries[0].tick
    );
    while v
        .read(&mut pts)
        .unwrap_or_else(|| panic!("video failed at {frames}"))
        == 1
    {
        if frames == 0 {
            first = started.elapsed().as_secs_f64()
        }
        assert!(pts >= prev);
        prev = pts;
        let Pixels::Yuv(y, u, cr) = v.pixels() else {
            panic!()
        };
        assert_eq!(y.len(), (v.w * v.h) as usize);
        if let Some(file) = yuv.as_mut() {
            for plane in [y, u, cr] {
                file.write_all(plane).unwrap()
            }
        }
        if frames == 0 || frames == count / 2 || frames + 1 == count {
            check.push((pts, y.to_vec()))
        }
        frames += 1;
    }
    let video = started.elapsed().as_secs_f64();
    assert!(frames > 0);
    let mut samples = 0;
    let mut blocks = 0;
    if let Some(mut a) = a {
        let mut last = -1.;
        while a
            .read(&mut pts)
            .unwrap_or_else(|| panic!("audio failed at {blocks}"))
            == 1
        {
            assert!(pts >= last);
            last = pts;
            samples += a.buf.len() / (2 * a.channels as usize);
            blocks += 1;
            if let Some(f) = pcm.as_mut() {
                f.write_all(&a.buf).unwrap()
            }
        }
        eprintln!(
            "audio_frames={samples} channels={} rate={} blocks={} time={:.6}",
            a.channels,
            a.rate(),
            blocks,
            samples as f64 / a.rate() as f64
        );
        if std::env::var_os("WV_VERIFY").is_some() {
            let mut a = Track::Audio(a);
            let t = length / 2.;
            a.seek(t);
            assert_eq!(a.read(&mut pts), 1);
            assert!((pts - t).abs() < 0.001);
        }
    }
    eprintln!(
        "frames={frames} first={first:.6} video={video:.6} total={:.6}",
        started.elapsed().as_secs_f64()
    );
    if std::env::var_os("WV_VERIFY").is_some() {
        let mut t = Track::Video(v);
        for (want, reference) in check.into_iter().rev() {
            t.seek(want);
            loop {
                assert_eq!(t.read(&mut pts), 1);
                if pts + 0.000001 >= want {
                    break;
                }
            }
            assert!((pts - want).abs() < 0.00001);
            let Track::Video(v) = &t else { unreachable!() };
            let Pixels::Yuv(y, _, _) = v.pixels() else {
                unreachable!()
            };
            assert!(y == reference);
        }
    }
}

#[test]
#[ignore = "supply locally generated track fixtures"]
fn check_tracks_20() {
    let path = std::path::PathBuf::from(std::env::var_os("WV_TRACKS").unwrap());
    for name in ["multi.mkv", "multi.mp4"] {
        let (_, audio, mut sel) = open_tracks(&path.join(name)).expect(name);
        assert_eq!(sel.labels.len(), 2, "{name}");
        assert_eq!(sel.subtitles.len(), 2, "{name}");
        assert!(sel.subtitles[0]
            .1
            .to_str()
            .unwrap()
            .contains("РџСЂРёРІРµС‚"));
        assert!(sel.subtitles[1].1.to_str().unwrap().contains("Hello"));
        let mut a = Track::Audio(audio.unwrap());
        let mut b = Track::Audio(sel.audio[1].take().unwrap());
        for at in [0., 3.8, 1.5] {
            for t in [&mut a, &mut b] {
                t.seek(at);
                let mut ts = 0.;
                assert_eq!(t.read(&mut ts), 1);
                assert!((ts - at).abs() < 0.03)
            }
        }
    }
    for filename in ["surround.mkv", "surround71.mkv"] {
        let mut t = Track::Audio(open_tracks(&path.join(filename)).unwrap().1.unwrap());
        let mut n = 0usize;
        while t.read(&mut 0.) == 1 {
            if let Track::Audio(a) = &mut t {
                assert_eq!(a.channels, 2);
                n += a.samples(100).len() / 4;
            }
        }
        assert!(n.abs_diff(288000) < 1024, "samples={n}");
    }
}
#[test]
#[ignore = "local HEVC fixtures, compares all decoded YUV samples through an external test decoder"]
fn check_hevc_20() {
    let path = std::path::PathBuf::from(std::env::var_os("WV_TRACKS").unwrap());
    for name in ["hevc.mp4", "hevc.mkv"] {
        let input = path.join(name);
        let (mut v, _, _) = open_tracks(&input).expect(name);
        let Decoder::Web(d) = &v.decoder else {
            panic!()
        };
        let c = d.hevc.as_ref().unwrap();
        let mut out = vec![];
        let mut bytes = vec![];
        for e in &v.index.entries {
            let data = region(&mut v.file, e.offset, e.size as u64).unwrap();
            c.packet(&data, e.key, &mut bytes).unwrap();
            out.extend_from_slice(&bytes)
        }
        let scratch = Scratch::new("check-hevc");
        let dst = scratch.0.join("annex.hevc");
        std::fs::write(&dst, out).unwrap();
        let hash = |p: &Path| {
            let o = Command::new("ffmpeg")
                .args(["-v", "error", "-i"])
                .arg(p)
                .args(["-an", "-fps_mode", "passthrough", "-f", "hash", "-"])
                .output()
                .unwrap();
            assert!(o.status.success() && !o.stdout.is_empty());
            o.stdout
        };
        assert_eq!(v.index.entries.len(), 144);
        assert_eq!(hash(&input), hash(&dst));
    }
}

// Decode and hand NV12 to a CPU consumer, without the presentation clock.
// Do not allow a software fallback to produce a misleading score.
#[test]
#[ignore = "WV_INPUT points to a local AVC clip, requires Vulkan Video"]
fn vulkan_throughput() {
    let path = std::path::PathBuf::from(std::env::var_os("WV_INPUT").unwrap());
    if std::env::var_os("WV_DEVICE_FRAMES").is_some() {
        return vulkan_web();
    }
    let started = std::time::Instant::now();
    let mut video = open(&path).unwrap().0;
    assert!(video.try_vulkan(), "No Vulkan AVC device");
    let count = video.index.entries.len();
    let mut first = 0.0;
    let mut pts = 0.;
    let mut elapsed = Vec::new();
    let mut reference = std::env::var_os("WV_NV12").map(|path| File::open(path).unwrap());
    let mut scratch = vec![];
    for i in 0..count {
        let before = std::time::Instant::now();
        assert_eq!(video.read(&mut pts), Some(1));
        assert_eq!(pts, video.index.seconds(video.index.entries[i].tick));
        let frame = video
            .vk
            .as_mut()
            .and_then(|vk| vk.current.take())
            .unwrap_or_else(|| panic!("Vulkan fallback at frame {i}"));
        if i == 0 {
            first = started.elapsed().as_secs_f64();
        }
        if let Some(f) = reference.as_mut() {
            scratch.resize(frame.frame.len(), 0);
            f.read_exact(&mut scratch).unwrap();
            assert!(scratch[..] == frame.frame[..], "NV12 mismatch at {i}");
        }
        std::hint::black_box(&frame.frame[..]);
        elapsed.push(before.elapsed());
    }
    assert_eq!(video.read(&mut pts), Some(0));
    if let Some(f) = reference.as_mut() {
        assert_eq!(f.read(&mut [0]).unwrap(), 0);
    }
    let secs = started.elapsed().as_secs_f64();
    elapsed.sort_unstable();
    eprintln!(
        "frames={count} first_ms={:.3} total_ms={:.3} fps={:.2} p95_ms={:.3}",
        first * 1000.,
        secs * 1000.,
        count as f64 / secs,
        elapsed[count * 95 / 100].as_secs_f64() * 1000.
    );
}

#[test]
#[ignore = "WV_INPUT points to a VP9 or AV1 clip, WV_YUV to its reference I420"]
fn check_visible_planes() {
    let path = std::path::PathBuf::from(std::env::var_os("WV_INPUT").unwrap());
    let mut file = File::open(std::env::var_os("WV_YUV").unwrap()).unwrap();
    let mut video = open(&path).unwrap().0;
    video.allow_pitched();
    let mut frame = vec![0; (video.w * video.h) as usize * 3 / 2];
    let mut track = Track::Video(video);
    let mut pts = 0.;
    let mut count = 0;
    loop {
        match track.read(&mut pts) {
            0 => break,
            1 => (),
            _ => panic!("decode failed at {count}"),
        }
        file.read_exact(&mut frame).unwrap();
        assert!(snapshot(&track) == frame, "YUV mismatch at {count}");
        count += 1;
    }
    assert!(count > 0);
    assert_eq!(file.read(&mut [0]).unwrap(), 0);
    eprintln!("verified_frames={count}");
}

#[test]
#[ignore = "WV_INPUT points to VP9/AV1/HEVC, WV_NV12 optionally supplies NV12 or raw P010"]
fn vulkan_web() {
    let path = std::path::PathBuf::from(std::env::var_os("WV_INPUT").unwrap());
    let local = std::env::var_os("WV_DEVICE_FRAMES").is_some();
    let start = std::time::Instant::now();
    let mut v = open(&path).unwrap().0;
    assert!(
        v.vulkan_output(local),
        "web video Vulkan initialization failed"
    );
    let mut reference = std::env::var_os("WV_NV12").map(|p| File::open(p).unwrap());
    let mut expected = vec![];
    let mut pts = 0.;
    let n = v.index.entries.len();
    let warm = (n / 4).min(24);
    let mut steady = start;
    let mut front = None;
    let mut staged = None;
    for i in 0..n {
        if i == warm {
            steady = std::time::Instant::now();
        }
        assert_eq!(v.read(&mut pts), Some(1));
        assert_eq!(pts, v.index.seconds(v.index.entries[i].tick));
        if local {
            let current = v.vkweb.as_ref().unwrap().local_frame().expect("GPU frame");
            // Hold the front and staged frame exactly as the player does.
            // Neither can be recycled for the next submission.
            for other in [&front, &staged].into_iter().flatten() {
                assert!(!std::rc::Rc::ptr_eq(other, &current));
            }
            staged = front.replace(current);
            if reference.is_none() {
                continue;
            }
        }
        let frame = v
            .vkweb
            .as_ref()
            .and_then(|s| s.frame())
            .unwrap_or_else(|| panic!("fallback at {i}"));
        if let Some(f) = &mut reference {
            expected.resize(frame.len(), 0);
            f.read_exact(&mut expected).unwrap();
            if let Some(pos) = expected.iter().zip(frame).position(|(a, b)| a != b) {
                panic!(
                    "frame {i} pixel {pos} got {} expected {} differences {}",
                    frame[pos],
                    expected[pos],
                    expected.iter().zip(frame).filter(|(a, b)| a != b).count()
                );
            }
        }
        std::hint::black_box(frame);
    }
    let elapsed = steady.elapsed().as_secs_f64();
    eprintln!(
        "resident={local} steady_frames={} steady_fps={:.2} elapsed_ms={:.2}",
        n - warm,
        (n - warm) as f64 / elapsed,
        start.elapsed().as_secs_f64() * 1000.
    );
    drop((front, staged));
    assert_eq!(v.read(&mut pts), Some(0));
    if let Some(mut f) = reference {
        use std::io::{Seek, SeekFrom};
        assert_eq!(f.read(&mut [0]).unwrap(), 0);
        let mut track = Track::Video(v);
        for offset in [n * 2 / 3, n / 4, 0] {
            let t = track.index().seconds(track.index().entries[offset].tick);
            track.seek(t);
            let Track::Video(ref mut v) = track else {
                unreachable!()
            };
            f.seek(SeekFrom::Start((v.next * expected.len()) as u64))
                .unwrap();
            for _ in 0..(n - v.next).min(12) {
                assert_eq!(v.read(&mut pts), Some(1));
                let frame = v.vkweb.as_ref().unwrap().frame().unwrap();
                f.read_exact(&mut expected).unwrap();
                assert!(frame == expected, "seek mismatch");
            }
        }
    }
    eprintln!("frames={n}");
}

#[test]
#[ignore = "Requires WV_INPUT and WV_NV12 with a 1080p test clip"]
fn web_software_recovery() {
    let path = std::path::PathBuf::from(std::env::var_os("WV_INPUT").unwrap());
    let mut v = open(&path).unwrap().0;
    let mut file = File::open(std::env::var_os("WV_NV12").unwrap()).unwrap();
    let mut pts = 0.;
    assert!(v.try_vulkan());
    let size = (v.w * v.h) as usize;
    let mut expected = vec![0; size * 3 / 2];
    let mut track = Track::Video(v);
    for i in 0..16 {
        // Simulate a decoder discontinuity in the middle of a GOP.
        if i == 10 {
            let Track::Video(v) = &mut track else {
                unreachable!()
            };
            v.vkweb.as_mut().unwrap().seek(0, 0).unwrap();
        }
        assert_eq!(track.read(&mut pts), 1);
        file.read_exact(&mut expected).unwrap();
        if i >= 10 {
            let Track::Video(v) = &track else {
                unreachable!()
            };
            assert!(v.vkweb.is_none());
            assert_eq!(pts, v.index.seconds(v.index.entries[i].tick));
            let data = snapshot(&track);
            assert!(data[..size] == expected[..size]);
            for (k, pair) in expected[size..].chunks_exact(2).enumerate() {
                assert_eq!(pair, [data[size + k], data[size + size / 4 + k]]);
            }
        }
    }
}

#[test]
fn matroska_lossless_audio_and_seek() {
    let temp = Scratch::new("mkv-sound");
    for codec in ["flac", "pcm_s16le", "pcm_s16be"] {
        let path = temp.clip(&format!("{codec}.mkv"), "libx264", "yuv420p", codec);
        let reference = expected(&path, &["-vn", "-f", "s16le"]);
        let mut track = Track::Audio(open(&path).unwrap().1.expect(codec));
        let mut pts = 0.;
        for pos in [0usize, 42613, 1249] {
            track.seek(pos as f64 / 48000.);
            let mut cursor = pos * 4;
            while track.read(&mut pts) == 1 {
                assert!((pts - cursor as f64 / 192000.).abs() < 1e-6);
                let Track::Audio(a) = &mut track else {
                    unreachable!()
                };
                let block = a.samples(100);
                assert!(
                    block == &reference[cursor..cursor + block.len()],
                    "{codec} at {cursor}"
                );
                cursor += block.len();
            }
            assert_eq!(cursor, reference.len());
        }
    }
}

#[test]
#[ignore = "local Matroska with three AC-3 tracks"]
fn film_sound_tracks() {
    let path = std::path::PathBuf::from(std::env::var_os("WV_INPUT").unwrap());
    let (_, a, mut tracks) = open_tracks(&path).unwrap();
    assert_eq!(tracks.audio.len(), 3);
    assert_eq!(tracks.subtitles.len(), 3);
    tracks.audio[0] = a;
    for (i, a) in tracks.audio.into_iter().enumerate() {
        let mut track = Track::Audio(a.unwrap());
        let mut pts = 0.;
        let mut count = 0;
        let mut peak = 0;
        for t in [0., 10.15, 210.1, 1001.3, 2640.4] {
            track.seek(t);
            for j in 0..100 {
                assert_eq!(track.read(&mut pts), 1, "{i} {t} {j}");
                if j == 0 {
                    assert!((pts - t).abs() < 0.0001);
                }
                let Track::Audio(ref a) = track else {
                    unreachable!()
                };
                assert_eq!(a.channels, 2);
                for s in a.buf.chunks_exact(2) {
                    peak = peak.max(i16::from_le_bytes([s[0], s[1]]).unsigned_abs());
                }
                count += 1;
            }
        }
        eprintln!("{} {count} blocks, peak={peak}", tracks.labels[i]);
        assert!(peak > 100);
    }
}

#[test]
#[ignore = "WV_INPUT Vulkan seek latency. WV_NV12 optionally checks each result"]
fn measure_seek() {
    let path = std::path::PathBuf::from(std::env::var_os("WV_INPUT").unwrap());
    let mut reference = std::env::var_os("WV_NV12").map(|p| File::open(p).unwrap());
    let mut v = open(&path).unwrap().0;
    assert!(v.vulkan_output(std::env::var_os("WV_DEVICE_FRAMES").is_some()));
    let mut track = Track::Video(v);
    let count = track.index().entries.len();
    let mut elapsed = Vec::new();
    let mut scratch = vec![];
    // Continuous forward scrubbing exercises reuse of already decoded
    // references. The default mix also checks backwards jumps and resets.
    let targets = if std::env::var_os("WV_SCRUB").is_some() {
        [0, 7, 15, 23, 31, 39, 47, 55, 63, 71, 79, 87, 95]
    } else {
        [0, 87, 39, 68, 24, 91, 17, 51, 78, 30, 59, 12, 94]
    };
    for pct in targets {
        let n = (count - 3) * pct / 100;
        let t = track.index().seconds(track.index().entries[n].tick);
        let start = std::time::Instant::now();
        track.seek_playback(t);
        let Track::Video(v) = &mut track else {
            unreachable!()
        };
        let mut pts = 0.;
        while v.next < n {
            assert_eq!(v.read(&mut pts), Some(1));
        }
        assert_eq!(v.next, n);
        for i in n..=n + 2 {
            assert_eq!(v.read(&mut pts), Some(1));
            let frame = v
                .vkweb
                .as_ref()
                .and_then(|s| s.frame())
                .or_else(|| Some(&v.vk.as_ref()?.current.as_ref()?.frame[..]))
                .expect("Vulkan");
            assert_eq!(pts, v.index.seconds(v.index.entries[i].tick));
            if i == n && pct != 0 {
                elapsed.push(start.elapsed().as_secs_f64() * 1000.);
            }
            if let Some(f) = &mut reference {
                scratch.resize(frame.len(), 0);
                f.seek(SeekFrom::Start((i * frame.len()) as u64)).unwrap();
                f.read_exact(&mut scratch).unwrap();
                assert!(scratch == frame, "seek pixel mismatch at {i}");
            }
        }
    }
    elapsed.sort_by(f64::total_cmp);
    eprintln!(
        "seeks={} median_ms={:.3} total_ms={:.3}",
        elapsed.len(),
        (elapsed[5] + elapsed[6]) / 2.,
        elapsed.iter().sum::<f64>()
    );
}

#[test]
#[ignore = "WV_INPUT video fixture, WV_DUMP path for raw I420/RGBA or PCM output"]
fn extra_fixture() {
    use std::io::Write;
    let path = std::path::PathBuf::from(std::env::var_os("WV_INPUT").unwrap());
    let (v, a) = open(&path).expect("container");
    let sound = std::env::var_os("WV_SOUND").is_some();
    let mut track = if sound {
        let mut a = a.expect("audio track");
        if let Ok(ch) = std::env::var("WV_SPEAKERS") {
            a.set_output(ch.parse().unwrap());
        }
        Track::Audio(a)
    } else {
        Track::Video(v)
    };
    let mut dst = File::create(std::env::var_os("WV_DUMP").unwrap()).unwrap();
    let target: Option<f64> = std::env::var("WV_AT").ok().map(|v| v.parse().unwrap());
    if let Some(t) = target {
        track.seek(t);
    }
    let mut k = 0;
    let mut pts = 0.;
    loop {
        let result = track.read(&mut pts);
        if result == 0 {
            break;
        }
        assert_eq!(result, 1, "read after {k} at {pts}");
        if target.is_some_and(|t| pts + 0.0001 < t) {
            continue;
        }
        match &mut track {
            Track::Video(v) => match v.pixels() {
                Pixels::Pitched(p) => {
                    for (i, (plane, stride)) in p.into_iter().enumerate() {
                        let scale = if i == 0 { 1 } else { 2 };
                        for row in plane.chunks_exact(stride).take(v.h as usize / scale) {
                            dst.write_all(&row[..v.w as usize / scale]).unwrap();
                        }
                    }
                }
                Pixels::Yuv(y, u, v) => {
                    for p in [y, u, v] {
                        dst.write_all(p).unwrap()
                    }
                }
                Pixels::Jpeg(p) => dst.write_all(p).unwrap(),
                _ => panic!("unexpected pixel format"),
            },
            Track::Audio(a) => dst.write_all(a.samples(100)).unwrap(),
        }
        k += 1;
        if target.is_some() && !sound {
            break;
        }
    }
    eprintln!("format={:?}", track.name());
    assert!(k > 0);
}

#[test]
#[ignore = "WV_INPUT and optional WV_FULL_SCAN for local track audit"]
fn track_audit() {
    let path = std::path::PathBuf::from(std::env::var_os("WV_INPUT").unwrap());
    let full = std::env::var_os("WV_FULL_SCAN").is_some();
    let start = std::time::Instant::now();
    let (v, a, mut s) = open_mode(&path, !full).expect("container");
    let ms = start.elapsed().as_secs_f64() * 1000.;
    let mut v = v;
    let hardware = std::env::var_os("WV_TEST_VK").is_some() && v.try_vulkan();
    let mut vt = Track::Video(v);
    let mut pts = 0.;
    let mut ok = 0;
    eprintln!("accelerated={hardware}");
    let audit_end = full && std::env::var_os("WV_NEAR_END").is_some();
    let points = |duration: f64| {
        let mut times = vec![0., if full { duration * 0.55 } else { 3.0 }];
        if audit_end {
            times.push((duration - 1.).max(0.));
        }
        times
    };
    if audit_end {
        eprintln!(
            "duration={} frames={}",
            vt.duration(),
            vt.index().entries.len()
        );
    }
    for seek in points(vt.duration()) {
        if seek > 0. {
            vt.seek(seek)
        }
        for _ in 0..600 {
            if vt.read(&mut pts) != 1 {
                break;
            }
            if pts + 0.001 >= seek {
                if let Track::Video(v) = &vt {
                    if let Some(vk) = &v.vk {
                        assert!(vk.current.is_some())
                    } else if let Some(web) = &v.vkweb {
                        assert!(web.frame().is_some())
                    } else {
                        assert!(!hardware, "Vulkan fallback");
                        assert!(!snapshot(&vt).is_empty());
                    }
                }
                ok += 1;
                break;
            }
        }
    }
    let mut sounds = 0;
    if a.is_some() {
        s.audio[0] = a;
    }
    for (i, slot) in std::mem::take(&mut s.audio).into_iter().enumerate() {
        let mut at = Track::Audio(slot.unwrap());
        let mut good = true;
        for pos in points(at.duration()) {
            if pos > 0. {
                at.seek(pos)
            }
            for _ in 0..4 {
                if at.read(&mut pts) != 1 {
                    good = false;
                    break;
                }
                let Track::Audio(a) = &mut at else {
                    unreachable!()
                };
                if a.samples(100).is_empty() {
                    good = false;
                    break;
                }
            }
        }
        if good {
            sounds += 1
        } else {
            eprintln!("bad track {i} {}", s.labels[i])
        }
    }
    if std::env::var_os("WV_CHECK_TEXT").is_some() {
        let mut subs = std::mem::take(&mut s.subtitles);
        while s.text.is_some() {
            s.poll_text(&mut subs);
            std::thread::sleep(std::time::Duration::from_millis(5))
        }
        s.subtitles = subs;
    }
    eprintln!(
        "AUDIT {ok} {} {sounds} {} {ms:.2}",
        s.labels.len(),
        s.subtitles.len()
    );
    assert_eq!(
        (ok, sounds),
        (if audit_end { 3 } else { 2 }, s.labels.len())
    );
}

#[test]
fn lossless_and_vp8_indexed() {
    let tmp = Scratch::new("extended-codecs");
    for video in ["libvpx", "ffv1"] {
        let path = tmp.clip(&format!("{video}.mkv"), video, "yuv420p", "pcm_s24le");
        let reference = expected(&path, &["-an", "-pix_fmt", "yuv420p", "-f", "rawvideo"]);
        let (v, a) = open(&path).unwrap();
        let mut track = Track::Video(v);
        let mut pts = 0.;
        let mut got = Vec::new();
        while track.read(&mut pts) == 1 {
            got.extend_from_slice(&snapshot(&track))
        }
        assert!(got == reference, "{video}");
        track.seek(0.6);
        loop {
            assert_eq!(track.read(&mut pts), 1);
            if pts >= 0.6 {
                break;
            }
        }
        let frame = snapshot(&track);
        assert!(frame == reference[15 * frame.len()..16 * frame.len()]);
        let mut audio = Track::Audio(a.unwrap());
        audio.seek(0.25);
        assert_eq!(audio.read(&mut pts), 1);
        assert!((pts - 0.25).abs() < 1e-6);
    }
}
