use super::*;
pub fn packed(p: &Path) -> bool {
    matches!(
        ext(p).as_str(),
        "7zip"
            | "xz"
            | "bzip2"
            | "bz2"
            | "gz"
            | "gzip"
            | "wim"
            | "iso"
            | "cab"
            | "7z"
            | "cb7"
            | "cbr"
            | "rar"
            | "tar"
            | "cbt"
    )
}
pub(crate) fn seven(path: &Path, entry: Option<&str>) -> Res<Vec<u8>> {
    use std::process::{Command, Stdio};
    let exe = std::env::current_exe()?
        .parent()
        .unwrap()
        .join("Archives")
        .join(if cfg!(windows) { "7z.exe" } else { "7z" });
    let mut cmd = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let max = if let Some(name) = entry {
        cmd.args(["x", "-so", "-spd", "-ssc", "--"])
            .arg(path)
            .arg(name);
        384 << 20
    } else {
        cmd.args(["l", "-slt", "-ba", "-sccUTF-8", "--"]).arg(path);
        16 << 20
    };
    let mut child = cmd
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut v = vec![];
    let result = child
        .stdout
        .take()
        .unwrap()
        .take(max + 1)
        .read_to_end(&mut v);
    if result.is_err() || v.len() as u64 > max {
        let _ = child.kill();
        let _ = child.wait();
        return Err("Превышен лимит архива".into());
    }
    if !child.wait()?.success() {
        return Err("Архив повреждён или защищён паролем".into());
    }
    Ok(v)
}
pub fn edit(b: &RgbaImage, id: usize, args: &str) -> Res<RgbaImage> {
    use image::imageops::*;
    let (w, h) = b.dimensions();
    let vals = args
        .split_whitespace()
        .map(str::parse::<u32>)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(match id {
        21 => rotate90(b),
        22 => rotate270(b),
        23 => flip_horizontal(b),
        24 => flip_vertical(b),
        60 => {
            let &[x, y, a, c] = vals.as_slice() else {
                return Err("Введите X Y ширину и высоту".into());
            };
            check(a, c)?;
            if x > w || y > h || a > w - x || c > h - y {
                return Err("Рамка выходит за края".into());
            }
            crop_imm(b, x, y, a, c).to_image()
        }
        61 => {
            let &[a, c] = vals.as_slice() else {
                return Err("Введите ширину и высоту".into());
            };
            let (a, c) = if c == 0 && w > 0 {
                (a, (a as f64 * h as f64 / w as f64).round().max(1.) as u32)
            } else {
                (a, c)
            };
            check(a, c)?;
            resize(b, a, c, FilterType::Lanczos3)
        }
        62 => {
            let mut o = b.clone();
            invert(&mut o);
            o
        }
        63 => {
            let mut o = b.clone();
            for p in o.pixels_mut() {
                let g = ((p[0] as u32 * 77 + p[1] as u32 * 150 + p[2] as u32 * 29) >> 8) as u8;
                p.0[..3].fill(g)
            }
            o
        }
        64 => blur(b, 2.),
        65 => unsharpen(b, 1.2, 3),
        66 => brighten(b, 15),
        67 => brighten(b, -15),
        68 => contrast(b, 15.),
        69 => contrast(b, -15.),
        70 => rotate180(b),
        _ => return Err("Эффект".into()),
    })
}
pub fn compare(a: &RgbaImage, b: &RgbaImage, mode: usize) -> RgbaImage {
    compare_with(a, b, mode, 50, 50, false)
}
pub fn compare_with(
    a: &RgbaImage,
    b: &RgbaImage,
    mode: usize,
    opacity: u32,
    split: u32,
    horizontal: bool,
) -> RgbaImage {
    let (w, h) = b.dimensions();
    let opacity = opacity.min(100);
    let split = split.min(100);
    let mut o = b.clone();
    for (x, y, p) in o.enumerate_pixels_mut() {
        let q = a.get_pixel(
            ((x as u64 * a.width() as u64) / w as u64) as u32,
            ((y as u64 * a.height() as u64) / h as u64) as u32,
        );
        match mode {
            1 => {
                for k in 0..4 {
                    p[k] = ((p[k] as u32 * (100 - opacity) + q[k] as u32 * opacity) / 100) as u8
                }
            }
            2 => {
                for k in 0..3 {
                    p[k] = p[k].abs_diff(q[k])
                }
                p[3] = 255
            }
            3 if (if horizontal {
                y < h * split / 100
            } else {
                x < w * split / 100
            }) =>
            {
                *p = *q
            }
            _ => {}
        }
    }
    o
}
pub fn metadata(i: &Item) -> String {
    let Ok(bytes) = i.data() else {
        return String::new();
    };
    let mut s = format!("{} байт\n", bytes.len());
    if let Ok(doc) = exif::Reader::new().read_from_container(&mut Cursor::new(bytes)) {
        for f in doc
            .fields()
            .filter(|f| {
                matches!(
                    f.tag,
                    exif::Tag::Make
                        | exif::Tag::Model
                        | exif::Tag::LensModel
                        | exif::Tag::DateTimeOriginal
                        | exif::Tag::ExposureTime
                        | exif::Tag::FNumber
                        | exif::Tag::PhotographicSensitivity
                        | exif::Tag::FocalLength
                        | exif::Tag::Orientation
                        | exif::Tag::GPSLatitude
                        | exif::Tag::GPSLongitude
                )
            })
            .take(14)
        {
            s.push_str(
                &format!("{}   {}\n", f.tag, f.display_value().with_unit(&doc))
                    .chars()
                    .take(180)
                    .collect::<String>(),
            )
        }
    }
    s
}
#[test]
fn effects() {
    let b = RgbaImage::from_pixel(4, 3, image::Rgba([10, 30, 20, 255]));
    assert_eq!(edit(&b, 61, "8 0").unwrap().dimensions(), (8, 6));
    assert!(edit(&b, 60, "3 2 2 2").is_err());
    assert_eq!(edit(&b, 60, "1 1 2 2").unwrap().dimensions(), (2, 2));
    assert_eq!(compare(&b, &b, 2)[(0, 0)].0, [0, 0, 0, 255]);
    assert_eq!(edit(&b, 62, "").unwrap()[(0, 0)][0], 245)
}
pub fn pdf(b: &RgbaImage) -> Res<Vec<u8>> {
    use std::io::Write;
    let (w, h) = b.dimensions();
    check(w, h)?;
    let mut jpg = vec![];
    let mut rgb = image::RgbImage::new(w, h);
    for (p, c) in rgb.pixels_mut().zip(b.pixels()) {
        for i in 0..3 {
            p[i] = 255 - (((255 - c[i] as u16) * c[3] as u16 + 127) / 255) as u8
        }
    }
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpg, 96).encode_image(&rgb)?;
    let k = (14400. / w.max(h) as f64).min(0.75);
    let (x, y) = (w as f64 * k, h as f64 * k);
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = vec![];
    let page = format!("q {x} 0 0 {y} 0 0 cm /Im0 Do Q\n");
    for (i,v) in ["<< /Type /Catalog /Pages 2 0 R >>".into(),"<< /Type /Pages /Count 1 /Kids [3 0 R] >>".into(),format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {x} {y}] /Resources << /XObject << /Im0 4 0 R >> >> /Contents 5 0 R >>"),format!("<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>",jpg.len()),format!("<< /Length {} >>\nstream\n{page}endstream",page.len())].iter().enumerate(){offsets.push(out.len());writeln!(out,"{} 0 obj\n{v}",i+1)?;if i==3{out.extend_from_slice(b"stream\n");out.extend_from_slice(&jpg);out.extend_from_slice(b"\nendstream\n")}out.extend_from_slice(b"endobj\n")}
    let offset = out.len();
    writeln!(out, "xref\n0 6\n0000000000 65535 f ")?;
    for i in offsets {
        writeln!(out, "{i:010} 00000 n ")?
    }
    writeln!(
        out,
        "trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{offset}\n%%EOF"
    )?;
    Ok(out)
}
#[test]
fn pdf_offsets() {
    let v = pdf(&RgbaImage::new(64, 64)).unwrap();
    let s = String::from_utf8_lossy(&v);
    let n = s
        .split("startxref\n")
        .nth(1)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .parse::<usize>()
        .unwrap();
    assert_eq!(&v[n..n + 4], b"xref");
}
pub fn logo(size: u32) -> RgbaImage {
    logo_on(size, [17, 20, 25])
}
pub fn logo_on(size: u32, background: [u8; 3]) -> RgbaImage {
    let mut img = image::load_from_memory_with_format(include_bytes!("logo.png"), F::Png)
        .unwrap()
        .into_rgba8();
    for p in img.pixels_mut() {
        let a = p[3] as u32;
        for (v, b) in p.0.iter_mut().zip(background) {
            *v = ((*v as u32 * a + b as u32 * (255 - a) + 127) / 255) as u8
        }
        p[3] = 255;
    }
    image::imageops::resize(&img, size, size, image::imageops::FilterType::Lanczos3)
}
#[test]
fn logo_dpi() {
    let light = logo_on(96, [240, 242, 248]);
    assert_eq!(light[(0, 0)].0, [240, 242, 248, 255]);
    for n in [96, 120, 144, 192, 240, 288, 384] {
        let v = logo(n);
        assert_eq!(v.dimensions(), (n, n));
        assert_eq!(v[(0, 0)].0, [17, 20, 25, 255]);
        if n == 96 {
            // The source mark is slightly translucent even in the middle.
            for (a, b) in v[(48, 48)].0.into_iter().zip(light[(48, 48)].0) {
                assert!(a.abs_diff(b) <= 4);
            }
        }
        assert!(v.pixels().any(|p| p[2] > 220 && p[1] > 155 && p[0] < 60));
    }
}
pub fn adjust(src: &RgbaImage, id: usize, args: &str) -> Res<RgbaImage> {
    let vals = args
        .split_whitespace()
        .map(str::parse::<f32>)
        .collect::<Result<Vec<_>, _>>()?;
    if vals.len() != if matches!(id, 178..=180) { 3 } else { 1 }
        || vals.iter().any(|v| !v.is_finite())
    {
        return Err("Проверьте параметры эффекта".into());
    }
    let n = vals[0];
    let k = n.clamp(-100., 100.) / 100.;
    if id == 160 {
        return Ok(image::imageops::huerotate(src, n.clamp(-360., 360.) as i32));
    }
    let (w, h) = src.dimensions();
    let mut out = src.clone();
    let mut seed = 194953u32;
    let soft = if matches!(id, 172 | 176) {
        Some(image::imageops::blur(
            src,
            if id == 172 { 4. } else { n.clamp(0.5, 6.) },
        ))
    } else {
        None
    };
    let gain = n.clamp(-6., 6.).exp2();
    for (x, y, q) in out.enumerate_pixels_mut() {
        let rgb = [q[0] as f32, q[1] as f32, q[2] as f32];
        let l = (rgb[0] * 0.2126 + rgb[1] * 0.7152 + rgb[2] * 0.0722) / 255.;
        let shadow = (1. - 2. * l).max(0.);
        let highlight = (2. * l - 1.).max(0.);
        let mid = 1. - shadow - highlight;
        let range = (rgb[0].max(rgb[1]).max(rgb[2]) - rgb[0].min(rgb[1]).min(rgb[2])) / 255.;
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        let noise = ((seed & 255) as f32 - 127.5) * k * 0.6;
        for c in 0..3 {
            let v = rgb[c];
            let value = match id {
                161 => v + (v - l * 255.) * k,
                162 => v + k * [48., 0., -48.][c],
                163 => v + k * [18., -42., 18.][c],
                164 => v + (v - l * 255.) * k * (1. - range),
                165 => v * gain,
                166 => 255. * (v / 255.).powf(1. / n.clamp(0.1, 5.)),
                167 => v + 80. * k * highlight,
                168 => v + 80. * k * shadow,
                169 => v + 64. * k * (1. - 4. * l).max(0.),
                170 => v + 64. * k * (4. * l - 3.).max(0.),
                171 => (v - 105.) * (1. + 0.5 * k) + 105. + (v - l * 255.) * k * 0.18,
                172 => v + (v - soft.as_ref().unwrap()[(x, y)][c] as f32) * k * 1.8,
                173 => v + noise,
                174 => {
                    let r = (2. * (x as f32 + 0.5) / w as f32 - 1.).powi(2)
                        + (2. * (y as f32 + 0.5) / h as f32 - 1.).powi(2);
                    v * (1. - k * r * r * 0.36)
                }
                175 => {
                    if v > k * 255. {
                        255. - v
                    } else {
                        v
                    }
                }
                176 => 255. - ((v - soft.as_ref().unwrap()[(x, y)][c] as f32).abs() * 7.).min(255.),
                177 => {
                    let levels = n.round().clamp(2., 256.) - 1.;
                    (v * levels / 255.).round() * 255. / levels
                }
                178..=180 => v + vals[c].clamp(-100., 100.) * [shadow, mid, highlight][id - 178],
                181 => l * 255. * [1.1, 0.96, 0.75][c] + noise,
                _ => return Err("Неизвестный эффект".into()),
            };
            q[c] = value.round().clamp(0., 255.) as u8
        }
    }
    Ok(out)
}
#[test]
fn adjustments() {
    let input = RgbaImage::from_pixel(8, 8, image::Rgba([80, 100, 40, 191]));
    for id in 160..=181 {
        let o = adjust(
            &input,
            id,
            if (178..=180).contains(&id) {
                "12 0 12"
            } else {
                "1"
            },
        )
        .unwrap();
        assert_eq!(o.dimensions(), (8, 8));
        assert_eq!(o[(0, 0)][3], 191)
    }
    assert_eq!(adjust(&input, 165, "1").unwrap()[(1, 1)][0], 160);
    assert!(adjust(&input, 165, "NaN").is_err());
}
pub fn capture_date(i: &Item) -> Option<String> {
    let doc = if i.entry.is_none() {
        exif::Reader::new()
            .read_from_container(&mut std::io::BufReader::new(fs::File::open(&i.path).ok()?))
            .ok()?
    } else {
        exif::Reader::new()
            .read_from_container(&mut Cursor::new(i.data().ok()?))
            .ok()?
    };
    let f = doc
        .get_field(exif::Tag::DateTimeOriginal, exif::In::PRIMARY)
        .or_else(|| doc.get_field(exif::Tag::DateTime, exif::In::PRIMARY))?;
    Some(f.display_value().to_string())
}
pub fn decode64(v: &[u8]) -> Res<Vec<u8>> {
    use base64::{engine::general_purpose::*, Engine};
    let data = if v.starts_with(b"data:") {
        let idx = v
            .iter()
            .position(|&c| c == b',')
            .ok_or("Ожидался data URI")?;
        &v[idx + 1..]
    } else {
        v
    };
    let clean = data
        .iter()
        .filter(|c| !c.is_ascii_whitespace())
        .copied()
        .collect::<Vec<u8>>();
    Ok(STANDARD
        .decode(&clean)
        .or_else(|_| STANDARD_NO_PAD.decode(&clean))?)
}
#[test]
fn data_uri() {
    assert_eq!(decode64(b"data:image/png;base64,YW\nJj").unwrap(), b"abc");
    assert!(decode64(b"!!!").is_err());
}
#[test]
fn split_overlay() {
    let a = RgbaImage::from_pixel(4, 4, image::Rgba([255; 4]));
    let b = RgbaImage::new(4, 4);
    let c = compare_with(&a, &b, 3, 50, 25, true);
    assert_eq!(c[(3, 0)][0], 255);
    assert_eq!(c[(0, 1)][0], 0);
    assert_eq!(compare_with(&a, &b, 1, 20, 50, false)[(2, 2)][0], 51);
}
/// Opaque frames can share RGBA bytes with the decoder and editor.
pub fn opaque(buf: &RgbaImage) -> bool {
    crate::alpha_full(buf.as_raw())
}
pub fn small_neighbor(path: &Path) -> bool {
    if !path.metadata().is_ok_and(|m| m.len() <= 32 << 20) {
        return false;
    }
    image::image_dimensions(path).is_ok_and(|(x, y)| x as u64 * y as u64 <= 24_000_000)
}
pub fn animated_avif(k: &Item) -> bool {
    if ext(Path::new(&k.name())) != "avif" {
        return false;
    }
    let mut header = [0; 12];
    if k.entry.is_none() {
        fs::File::open(&k.path)
            .and_then(|mut f| f.read_exact(&mut header))
            .is_ok()
            && &header[8..] == b"avis"
    } else {
        k.data().is_ok_and(|v| v.get(8..12) == Some(b"avis"))
    }
}
#[test]
fn transparent_edge() {
    let mut b = RgbaImage::from_pixel(100, 100, image::Rgba([1, 2, 3, 255]));
    assert!(opaque(&b));
    b[(99, 99)][3] = 254;
    assert!(!opaque(&b))
}
