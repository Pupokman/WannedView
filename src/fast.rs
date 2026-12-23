use super::*;
pub fn alpha_full(buf: &[u8]) -> bool {
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("avx2") {
        return unsafe { avx(buf) };
    }
    buf.chunks_exact(4).all(|p| p[3] == 255)
}
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn avx(buf: &[u8]) -> bool {
    use std::arch::x86_64::*;
    let mut chunks = buf.chunks_exact(32);
    let mask = _mm256_set1_epi32(-16777216);
    for part in &mut chunks {
        if _mm256_testc_si256(_mm256_loadu_si256(part.as_ptr().cast()), mask) == 0 {
            return false;
        }
    }
    chunks.remainder().chunks_exact(4).all(|p| p[3] == 255)
}
// PCX version 5, 8-bit indexed or planar RGB. Other variants use the bundled codec.
pub(crate) fn pcx(b: &[u8]) -> Res<Pic> {
    if b.len() < 128 || b[..4] != [10, 5, 1, 8] {
        return Err("pcx".into());
    }
    let word = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]) as u32;
    let w = (word(8) + 1).checked_sub(word(4)).ok_or("width")?;
    let h = (word(10) + 1).checked_sub(word(6)).ok_or("height")?;
    check(w, h)?;
    let stride = word(66) as usize;
    let planes = b[65] as usize;
    if !matches!(planes, 1 | 3) || stride < w as usize || stride > w as usize + 8 {
        return Err("pcx layout".into());
    }
    let end = if planes == 1 {
        if b.len() < 897 || b[b.len() - 769] != 12 {
            return Err("palette".into());
        }
        b.len() - 769
    } else {
        b.len()
    };
    let mut bytes = b[128..end].iter();
    let mut out = RgbaImage::new(w, h);
    let mut row = vec![0; stride * planes];
    for line in out.rows_mut() {
        let mut pos = 0;
        while pos < row.len() {
            let mut v = *bytes.next().ok_or("short")?;
            let mut n = 1;
            if v >= 192 {
                n = (v & 63) as usize;
                v = *bytes.next().ok_or("rle")?
            }
            if n == 0 || pos + n > row.len() {
                return Err("run".into());
            }
            row[pos..pos + n].fill(v);
            pos += n
        }
        for (x, p) in line.enumerate() {
            *p = if planes == 3 {
                image::Rgba([row[x], row[x + stride], row[x + 2 * stride], 255])
            } else {
                let j = end + 1 + row[x] as usize * 3;
                image::Rgba([b[j], b[j + 1], b[j + 2], 255])
            }
        }
    }
    Ok(still(out))
}
pub fn thumbnail_cached(i: &Item, root: &Path) -> Res<RgbaImage> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let stamp = i.stamp();
    let mut hasher = DefaultHasher::new();
    (i, stamp, 1u8).hash(&mut hasher);
    let key = hasher.finish();
    let path = root.join(format!("{:02x}.wv", key & 255));
    let cache = stamp.is_some() && i.entry.is_none() && !root.as_os_str().is_empty();
    if cache {
        if let Ok(f) = fs::File::open(&path) {
            let mut b = vec![];
            if f.take(256021).read_to_end(&mut b).is_ok()
                && b.len() >= 20
                && b[..8] == key.to_le_bytes()
            {
                let num = |j: usize| u32::from_le_bytes(b[j..j + 4].try_into().unwrap());
                let (w, h) = (num(8), num(12));
                if (1..=320).contains(&w)
                    && (1..=200).contains(&h)
                    && b.len() == 20 + (w * h * 4) as usize
                    && num(16) == crc32fast::hash(&b[20..])
                {
                    return Ok(RgbaImage::from_raw(w, h, b.split_off(20)).unwrap());
                }
            }
        }
    }
    let p = load_frame(i, true)?;
    let (w, h) = p.buf.dimensions();
    let k = (320. / w as f64).min(200. / h as f64).min(1.);
    let t = image::imageops::thumbnail(
        &p.buf,
        ((w as f64 * k).round() as u32).clamp(1, 320),
        ((h as f64 * k).round() as u32).clamp(1, 200),
    );
    if cache && i.stamp() == stamp && fs::create_dir_all(root).is_ok() {
        use std::io::Write;
        let temp = path.with_extension(format!("{}.tmp", std::process::id()));
        if let Ok(mut f) = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temp)
        {
            let ok = [
                &key.to_le_bytes()[..],
                &t.width().to_le_bytes(),
                &t.height().to_le_bytes(),
                &crc32fast::hash(t.as_raw()).to_le_bytes(),
                t.as_raw(),
            ]
            .iter()
            .all(|x| f.write_all(x).is_ok());
            drop(f);
            if ok {
                let _ = fs::rename(&temp, &path);
            }
            let _ = fs::remove_file(temp);
        }
    }
    Ok(t)
}
#[test]
fn alpha() {
    for n in 1..66 {
        let mut v = vec![255; n * 4];
        assert!(alpha_full(&v));
        for j in 0..n {
            v[j * 4 + 3] = 254;
            assert!(!alpha_full(&v));
            v[j * 4 + 3] = 255
        }
    }
}
#[test]
fn preview() {
    let d = std::env::temp_dir().join(format!("wv64-{}", std::process::id()));
    fs::create_dir_all(&d).unwrap();
    let i = Item::file(d.join("a.png"));
    RgbaImage::new(1280, 720).save(&i.path).unwrap();
    let p = display(&i, (640, 360), || false).unwrap();
    assert_eq!(p.source, Some((1280, 720)));
    assert_eq!(p.buf.dimensions(), (640, 360));
    assert!(display(&i, (640, 360), || true).is_err());
    let cache = d.join("cache");
    let a = thumbnail_cached(&i, &cache).unwrap();
    assert_eq!(a, thumbnail_cached(&i, &cache).unwrap());
    fs::write(
        fs::read_dir(&cache)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path(),
        b"x",
    )
    .unwrap();
    assert_eq!(a, thumbnail_cached(&i, &cache).unwrap());
    fs::remove_dir_all(d).unwrap()
}
#[test]
fn adaptive() {
    let i = Item::file(std::env::temp_dir().join(format!("adaptive{}.png", std::process::id())));
    fs::write(&i.path, b"sample").unwrap();
    let mut c = Cache::default();
    let a = Arc::new(still(RgbaImage::new(2048, 2048)));
    c.put(i.clone(), i.stamp(), a.clone());
    assert!(Arc::ptr_eq(&a, &c.get(&i).unwrap()));
    fs::write(&i.path, b"changed").unwrap();
    assert!(c.get(&i).is_none());
    fs::remove_file(i.path).unwrap();
}
#[test]
fn jpeg_fit() {
    let i = Item::file(std::env::temp_dir().join(format!("scaled{}.jpg", std::process::id())));
    image::RgbImage::new(1280, 720).save(&i.path).unwrap();
    let p = display(&i, (640, 360), || false).unwrap();
    assert_eq!(p.source, Some((1280, 720)));
    assert_eq!(p.buf.dimensions(), (640, 360));
    assert_eq!(load_frame(&i, false).unwrap().buf.dimensions(), (1280, 720));
    fs::remove_file(i.path).unwrap();
}

#[test]
fn rgb_half() {
    let i = Item::file(std::env::temp_dir().join(format!("rgb-{}.png", std::process::id())));
    image::RgbImage::from_fn(8, 4, |x, y| image::Rgb([x as u8 * 4, y as u8 * 2, 42]))
        .save(&i.path)
        .unwrap();
    let p = display(&i, (4, 2), || false).unwrap();
    assert_eq!(p.buf.get_pixel(3, 1).0, [26, 5, 42, 255]);
    assert_eq!(load_frame(&i, false).unwrap().buf.dimensions(), (8, 4));
    fs::remove_file(i.path).unwrap();
}
#[test]
fn planar() {
    let mut b = vec![0; 128];
    b[..4].copy_from_slice(&[10, 5, 1, 8]);
    b[65] = 3;
    b[66] = 2;
    b.extend([15, 0, 32, 0, 70, 0]);
    assert_eq!(pcx(&b).unwrap().buf.get_pixel(0, 0).0, [15, 32, 70, 255]);
    b.pop();
    assert!(pcx(&b).is_err())
}
