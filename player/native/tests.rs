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
        ("клип.mov", "qtrle", "argb", "pcm_s16le"),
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
        let start = bytes.windows(4).rposition(|p| p == tag).unwrap() + offset;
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
        assert!(open(&path).is_none());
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
    assert_eq!(PROFILES.iter().filter(|p| p.playable()).count(), 3);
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
        if !profile.playable() {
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
        .all(|(_, profiles)| profiles.iter().all(|p| !p.profile.playable()))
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
        assert!(sel.subtitles[0].1.to_str().unwrap().contains("Привет"));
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
