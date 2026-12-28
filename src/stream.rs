use super::*;
use std::io::BufReader;
pub fn load_frame(i: &Item, thumb: bool) -> Res<Pic> {
    if i.entry.is_none() && i.path.metadata()?.len() <= 384 << 20 {
        match ext(&i.path).as_str() {
            "bmp" => {
                if let Ok(p) = scan_bmp::file(i, &|| false) {
                    return Ok(p);
                }
            }
            "png" => {
                if let Ok(p) = rows(i, thumb) {
                    return Ok(p);
                }
            }
            "jpg" | "jpeg" | "jfif" if thumb => {
                if let Ok(p) = small_jpeg(i) {
                    return Ok(p);
                }
            }
            "jpg" | "jpeg" | "jfif" | "jpe" if !thumb => {
                if let Ok(p) = direct_jpeg::file(i, None) {
                    return Ok(p);
                }
            }
            _ => {}
        }
    }
    #[cfg(windows)]
    if !thumb
        && i.entry.is_none()
        && matches!(ext(&i.path).as_str(), "jpg" | "jpeg" | "jfif")
        && i.path.metadata()?.len() <= 384 << 20
    {
        if let Ok(p) = crate::wic::jpeg(&i.path) {
            return Ok(p);
        }
    }
    read(i)
}
fn small_jpeg(i: &Item) -> Res<Pic> {
    let (x, y) = (320, 200);
    if let Ok(p) = direct_jpeg::file(i, Some((x, y))) {
        return Ok(p);
    }
    scaled(i, x, y)
}
fn scaled(i: &Item, x: u16, y: u16) -> Res<Pic> {
    let mut d = jpeg_decoder::Decoder::new(BufReader::new(fs::File::open(&i.path)?));
    d.read_info()?;
    let f = d.info().ok_or("jpeg")?;
    check(f.width.into(), f.height.into())?;
    if f.pixel_format != jpeg_decoder::PixelFormat::RGB24 {
        return Err("color".into());
    }
    let (w, h) = d.scale(x, y)?;
    let data = d.decode()?;
    if d.exif_data()
        .and_then(image::metadata::Orientation::from_exif_chunk)
        .is_some_and(|v| v != image::metadata::Orientation::NoTransforms)
    {
        return Err("orientation".into());
    }
    let mut out = RgbaImage::new(w.into(), h.into());
    rgb_row(&data, out.as_mut());
    Ok(still(out))
}
fn rows(i: &Item, thumb: bool) -> Res<Pic> {
    scan(i, thumb, (0, 0), &|| false)
}
fn scan(i: &Item, thumb: bool, target: (u32, u32), cancel: &dyn Fn() -> bool) -> Res<Pic> {
    if i.path.metadata()?.len() <= 16 << 20 {
        let packed = i.data()?;
        if cancel() {
            return Err("cancelled".into());
        }
        if let Some(r) = scan_png::Rows::new(&packed) {
            return r.picture(thumb, target, cancel);
        }
    }
    let mut d = png::Decoder::new(BufReader::new(fs::File::open(&i.path)?));
    d.set_ignore_text_chunk(true);
    d.set_ignore_iccp_chunk(true);
    d.set_transformations(png::Transformations::EXPAND);
    let mut r = d.read_info()?;
    let f = r.info();
    let (w, h) = (f.width, f.height);
    check(w, h)?;
    let (c, b) = r.output_color_type();
    if f.interlaced
        || f.animation_control.is_some()
        || f.exif_metadata.is_some()
        || b != png::BitDepth::Eight
        || !matches!(c, png::ColorType::Rgb | png::ColorType::Rgba)
    {
        return Err("fallback".into());
    }
    picture(w, h, c.samples(), &mut r, thumb, target, cancel)
}
pub(super) trait Scanlines {
    fn row(&mut self) -> Res<&[u8]>;
    fn end(&mut self) -> Res<()>;
}

// Overlap I/O or inflation with pixel conversion on large images. The two
// buffers trade places, so memory use and cancellation latency stay bounded.
pub(super) struct Strips {
    current: Vec<u8>,
    ready: std::sync::mpsc::Receiver<Vec<u8>>,
    spare: std::sync::mpsc::SyncSender<Vec<u8>>,
}
impl Strips {
    pub fn next(&mut self) -> Res<&[u8]> {
        let block = self.ready.recv().map_err(|_| "short image")?;
        let old = std::mem::replace(&mut self.current, block);
        let _ = self.spare.send(old);
        Ok(&self.current)
    }
    pub fn current(&self) -> &[u8] {
        &self.current
    }
}
pub(super) fn pipeline<T>(
    bytes: usize,
    mut block: Vec<u8>,
    mut fill: impl FnMut(&mut Vec<u8>) -> Res<()> + Send,
    consume: impl FnOnce(Strips) -> Res<T>,
) -> Res<T> {
    use std::sync::mpsc::sync_channel;
    let size = block.len();
    let (send, ready) = sync_channel(1);
    let (spare, receive) = sync_channel(1);
    std::thread::scope(|scope| {
        let worker = std::thread::Builder::new().spawn_scoped(scope, move || -> Res<()> {
            for start in (0..bytes).step_by(size) {
                block.truncate(bytes - start);
                fill(&mut block)?;
                if send.send(block).is_err() || start + size >= bytes {
                    break;
                }
                let Ok(next) = receive.recv() else { break };
                block = next;
            }
            Ok(())
        })?;
        let result = consume(Strips {
            current: vec![0; size],
            ready,
            spare,
        });
        worker.join().map_err(|_| "image worker")??;
        result
    })
}
impl<R: std::io::BufRead + std::io::Seek> Scanlines for png::Reader<R> {
    fn row(&mut self) -> Res<&[u8]> {
        Ok(self.next_row()?.ok_or("PNG row")?.data())
    }
    fn end(&mut self) -> Res<()> {
        Ok(self.finish()?)
    }
}
pub(super) fn picture(
    w: u32,
    h: u32,
    n: usize,
    r: &mut impl Scanlines,
    thumb: bool,
    target: (u32, u32),
    cancel: &dyn Fn() -> bool,
) -> Res<Pic> {
    let k = if thumb {
        w.div_ceil(640).max(h.div_ceil(400))
    } else {
        if target.0 == 0 || target.1 == 0 {
            1
        } else {
            (w / target.0).max(h / target.1).clamp(1, 8)
        }
    };
    let finish = |out| {
        let mut p = still(out);
        if !thumb && k > 1 {
            p.source = Some((w, h))
        }
        p
    };
    let (u, v) = (w.div_ceil(k), h.div_ceil(k));
    let mut out = RgbaImage::new(u, v);
    if k == 2 && n == 4 && w % 2 == 0 && h % 2 == 0 {
        let mut first = vec![0; w as usize * 4];
        for (y, dst) in out.as_mut().chunks_exact_mut(u as usize * 4).enumerate() {
            if y % 16 == 0 && cancel() {
                return Err("cancelled".into());
            }
            first.copy_from_slice(r.row()?);
            let second = r.row()?;
            for ((a, b), p) in first
                .chunks_exact(8)
                .zip(second.chunks_exact(8))
                .zip(dst.chunks_exact_mut(4))
            {
                let (s, t, u, v) = (a[3] as u32, a[7] as u32, b[3] as u32, b[7] as u32);
                let sum = s + t + u + v;
                if sum == 1020 {
                    for j in 0..3 {
                        p[j] = ((a[j] as u16 + a[j + 4] as u16 + b[j] as u16 + b[j + 4] as u16 + 2)
                            >> 2) as u8;
                    }
                } else if sum > 0 {
                    for j in 0..3 {
                        let x = a[j] as u32 * s
                            + a[j + 4] as u32 * t
                            + b[j] as u32 * u
                            + b[j + 4] as u32 * v;
                        p[j] = ((x + sum / 2) / sum) as u8;
                    }
                }
                p[3] = ((sum + 2) / 4) as u8;
            }
        }
        r.end()?;
        return Ok(finish(out));
    }
    if k == 2 && n == 3 && w % 2 == 0 && h % 2 == 0 {
        let mut first = vec![0; w as usize * 3];
        for (y, dst) in out.as_mut().chunks_exact_mut(u as usize * 4).enumerate() {
            if y % 16 == 0 && cancel() {
                return Err("cancelled".into());
            }
            first.copy_from_slice(r.row()?);
            let second = r.row()?;
            for ((a, b), p) in first
                .chunks_exact(6)
                .zip(second.chunks_exact(6))
                .zip(dst.chunks_exact_mut(4))
            {
                for j in 0..3 {
                    p[j] = ((a[j] as u16 + a[j + 3] as u16 + b[j] as u16 + b[j + 3] as u16 + 2)
                        >> 2) as u8
                }
                p[3] = 255
            }
        }
        r.end()?;
        return Ok(finish(out));
    }
    if k > 1 && n == 3 {
        // RGB has no alpha. Accumulate unweighted channels and avoid dividing for every source pixel.
        let mut acc = vec![[0u32; 3]; u as usize];
        for (group, dst) in out.as_mut().chunks_exact_mut(u as usize * 4).enumerate() {
            let lines = k.min(h - group as u32 * k);
            for offset in 0..lines {
                if offset % 16 == 0 && cancel() {
                    return Err("cancelled".into());
                }
                let row = r.row()?;
                for (sum, pixels) in acc.iter_mut().zip(row.chunks(k as usize * 3)) {
                    for p in pixels.chunks_exact(3) {
                        sum[0] += p[0] as u32;
                        sum[1] += p[1] as u32;
                        sum[2] += p[2] as u32;
                    }
                }
            }
            for (x, (sum, p)) in acc.iter_mut().zip(dst.chunks_exact_mut(4)).enumerate() {
                let count = lines * k.min(w - x as u32 * k);
                for c in 0..3 {
                    p[c] = ((sum[c] + count / 2) / count) as u8
                }
                p[3] = 255;
                *sum = [0; 3]
            }
        }
        r.end()?;
        return Ok(finish(out));
    }
    let mut sums = vec![[0u64; 5]; if k == 1 { 0 } else { u as usize }];
    for y in 0..h {
        if y % 32 == 0 && cancel() {
            return Err("cancelled".into());
        }
        let row = r.row()?;
        let src = row;
        let dst = &mut out.as_mut()[((y / k) * u * 4) as usize..][..u as usize * 4];
        if k == 1 {
            if n == 4 {
                dst.copy_from_slice(src)
            } else {
                rgb_row(src, dst)
            }
        } else {
            for (s, part) in sums.iter_mut().zip(src.chunks(k as usize * n)) {
                for p in part.chunks_exact(n) {
                    let a = p.get(3).copied().unwrap_or(255) as u64;
                    for j in 0..3 {
                        s[j] += p[j] as u64 * a
                    }
                    s[3] += a;
                    s[4] += 1
                }
            }
            if (y + 1) % k == 0 || y + 1 == h {
                for (s, p) in sums.iter_mut().zip(dst.chunks_exact_mut(4)) {
                    for j in 0..3 {
                        p[j] = ((s[j] + s[3] / 2) / s[3].max(1)) as u8
                    }
                    p[3] = ((s[3] + s[4] / 2) / s[4]) as u8;
                    *s = [0; 5]
                }
            }
        }
    }
    r.end()?;
    Ok(finish(out))
}
pub(super) fn wbmp(data: &[u8]) -> Res<Pic> {
    let mut it = data.strip_prefix(&[0, 0]).ok_or("wbmp")?.iter();
    let mut number = || -> Res<u32> {
        let mut x = 0;
        for _ in 0..4 {
            let b = *it.next().ok_or("short")?;
            x = x * 128 + (b & 127) as u32;
            if b < 128 {
                return Ok(x);
            }
        }
        Err("size".into())
    };
    let (w, h) = (number()?, number()?);
    check(w, h)?;
    let stride = w.div_ceil(8);
    let a = it.as_slice();
    if a.len() != stride as usize * h as usize {
        return Err("length".into());
    }
    Ok(still(RgbaImage::from_fn(w, h, |x, y| {
        let t = 255 * ((a[(y * stride + x / 8) as usize] >> (7 - x % 8)) & 1);
        image::Rgba([t, t, t, 255])
    })))
}
#[test]
fn bits() {
    assert_eq!(
        wbmp(&[0, 0, 2, 1, 128]).unwrap().buf.as_raw(),
        &[255, 255, 255, 255, 0, 0, 0, 255]
    );
}
#[test]
fn same() {
    let i = Item::file(std::env::temp_dir().join(format!("wv-{}.png", std::process::id())));
    let a = RgbaImage::from_fn(1281, 803, |x, y| image::Rgba([x as u8, y as u8, 33, 124]));
    a.save(&i.path).unwrap();
    assert_eq!(rows(&i, false).unwrap().buf, a);
    assert_eq!(rows(&i, true).unwrap().buf.dimensions(), (427, 268));
    fs::remove_file(i.path).unwrap();
}

pub fn display(i: &Item, target: (u32, u32), cancel: impl Fn() -> bool) -> Res<Pic> {
    if cancel() {
        return Err("cancelled".into());
    }
    if i.entry.is_none() && i.path.metadata()?.len() <= 384 << 20 {
        let e = ext(&i.path);
        if e == "bmp" {
            if let Ok(p) = scan_bmp::file(i, &cancel) {
                return Ok(p);
            }
        } else if e == "png" {
            if let Ok(p) = scan(i, false, target, &cancel) {
                return Ok(p);
            }
        } else if matches!(e.as_str(), "jpg" | "jpeg" | "jfif" | "jpe") {
            if let Ok(pic) = direct_jpeg::fit(i, target) {
                return Ok(pic);
            }
            if let Ok((w, h)) = image::image_dimensions(&i.path) {
                check(w, h)?;
                let k = if target.0 == 0 || target.1 == 0 {
                    1
                } else {
                    (w / target.0).max(h / target.1).clamp(1, 8)
                };
                let result = if k >= 2 {
                    let k = if k >= 8 {
                        8
                    } else if k >= 4 {
                        4
                    } else {
                        2
                    };
                    let x = w.div_ceil(k) as u16;
                    let y = h.div_ceil(k) as u16;
                    scaled(i, x, y)
                } else {
                    return load_frame(i, false);
                };
                if let Ok(mut pic) = result {
                    if pic.buf.dimensions() != (w, h) {
                        pic.source = Some((w, h))
                    }
                    return Ok(pic);
                }
            }
        }
    }
    if cancel() {
        return Err("cancelled".into());
    }
    read(i)
}

fn rgb_row(mut src: &[u8], mut dst: &mut [u8]) {
    debug_assert_eq!(src.len() / 3, dst.len() / 4);
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("ssse3") {
        let done = unsafe { expand_rgb(src, dst) };
        src = &src[done * 3..];
        dst = &mut dst[done * 4..];
    }
    for (p, q) in src.chunks_exact(3).zip(dst.chunks_exact_mut(4)) {
        q.copy_from_slice(&[p[0], p[1], p[2], 255]);
    }
}
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "ssse3")]
unsafe fn expand_rgb(src: &[u8], dst: &mut [u8]) -> usize {
    use std::arch::x86_64::*;
    let shuf = _mm_setr_epi8(0, 1, 2, -1, 3, 4, 5, -1, 6, 7, 8, -1, 9, 10, 11, -1);
    let mut i = 0;
    // Each load reads 4 extra bytes. Leave the final short group for scalar conversion.
    while i * 3 + 16 <= src.len() && i * 4 + 16 <= dst.len() {
        let rgb = _mm_loadu_si128(src.as_ptr().add(i * 3).cast());
        let rgba = _mm_or_si128(_mm_shuffle_epi8(rgb, shuf), _mm_set1_epi32(-16777216));
        _mm_storeu_si128(dst.as_mut_ptr().add(i * 4).cast(), rgba);
        i += 4;
    }
    i
}
#[test]
fn expand_tails() {
    for w in 0..133 {
        let src: Vec<u8> = (0..3 * w).map(|i| (i * 79) as u8).collect();
        let mut dest = vec![0; 4 * w];
        rgb_row(&src, &mut dest);
        for (p, q) in src.chunks_exact(3).zip(dest.chunks_exact(4)) {
            assert_eq!(q, [p[0], p[1], p[2], 255]);
        }
    }
}
#[test]
fn rgb_odd_scale() {
    let i = Item::file(std::env::temp_dir().join(format!("wv-rgb-{}.png", std::process::id())));
    let a = image::RgbImage::from_fn(13, 11, |x, y| image::Rgb([x as u8, y as u8, 42]));
    a.save(&i.path).unwrap();
    let p = scan(&i, false, (4, 4), &|| false).unwrap();
    assert_eq!(p.source, Some((13, 11)));
    assert_eq!(p.buf.dimensions(), (5, 4));
    assert_eq!(p.buf[(4, 3)].0, [12, 10, 42, 255]);
    fs::remove_file(i.path).unwrap();
}
