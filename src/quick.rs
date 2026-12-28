use super::*;
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    io::Write,
    sync::atomic::{AtomicU64, Ordering},
};
static DISK: std::sync::Mutex<()> = std::sync::Mutex::new(());
static EPOCH: AtomicU64 = AtomicU64::new(0);
const SLOTS: u64 = 32;
const LIMIT: usize = 8 * 1024 * 1024;
pub fn disk_epoch() -> u64 {
    EPOCH.load(Ordering::Acquire)
}
pub fn remove_views(root: &Path) {
    let _lock = DISK.lock().unwrap_or_else(|e| e.into_inner());
    EPOCH.fetch_add(1, Ordering::AcqRel);
    if root.as_os_str().is_empty() {
        return;
    }
    for n in 0..SLOTS {
        let _ = fs::remove_file(root.join(format!("{n:02x}.frame")));
    }
}
fn cached(path: &Path, key: u64, target: (u32, u32)) -> Option<Pic> {
    let mut f = fs::File::open(path).ok()?;
    let mut header = [0u8; 28];
    f.read_exact(&mut header).ok()?;
    if header[..8] != key.to_le_bytes() {
        return None;
    }
    let word = |n| u32::from_le_bytes(header[n..n + 4].try_into().unwrap());
    let (w, h, x, y) = (word(8), word(12), word(16), word(20));
    check(w, h).ok()?;
    check(x, y).ok()?;
    if x > w || y > h || (x == w && y == h) || (x < target.0 && y < target.1) {
        return None;
    }
    let len = x as usize * y as usize * 4;
    if len + 28 > LIMIT || f.metadata().ok()?.len() != len as u64 + 28 {
        return None;
    }
    let mut buf = RgbaImage::new(x, y);
    f.read_exact(buf.as_mut()).ok()?;
    let mut digest = crc32fast::Hasher::new();
    digest.update(&header[..24]);
    digest.update(buf.as_raw());
    if digest.finalize() != word(24) {
        return None;
    }
    let mut p = still(buf);
    p.source = Some((w, h));
    Some(p)
}
pub fn quick_view(
    i: &Item,
    target: (u32, u32),
    root: &Path,
    epoch: u64,
    cancel: impl Fn() -> bool,
) -> Res<Pic> {
    if cancel() {
        return Err("cancelled".into());
    }
    if root.as_os_str().is_empty()
        || target.0 == 0
        || target.1 == 0
        || i.entry.is_some()
        || !matches!(ext(&i.path).as_str(), "jpg" | "jpeg" | "jfif" | "png")
        || epoch != disk_epoch()
    {
        return display(i, target, cancel);
    }
    let Some(stamp) = i.stamp() else {
        return display(i, target, cancel);
    };
    let mut hash = DefaultHasher::new();
    // Older JPEG previews cached coded dimensions even after EXIF rotation.
    let version = if ext(&i.path) == "png" { 1u8 } else { 2 };
    (i, stamp, target, version).hash(&mut hash);
    let key = hash.finish();
    let path = root.join(format!("{:02x}.frame", key % SLOTS));
    if let Some(pic) = cached(&path, key, target) {
        if !cancel() && epoch == disk_epoch() && i.stamp() == Some(stamp) {
            return Ok(pic);
        }
    }
    let p = display(i, target, &cancel)?;
    if let Some((w, h)) = p.source {
        if !cancel() && p.buf.len() + 28 <= LIMIT && i.stamp() == Some(stamp) {
            let mut header = key.to_le_bytes().to_vec();
            for v in [w, h, p.buf.width(), p.buf.height()] {
                header.extend(v.to_le_bytes())
            }
            let mut digest = crc32fast::Hasher::new();
            digest.update(&header);
            digest.update(p.buf.as_raw());
            header.extend(digest.finalize().to_le_bytes());
            let _guard = DISK.lock().unwrap_or_else(|e| e.into_inner());
            if epoch == disk_epoch() && !cancel() && fs::create_dir_all(root).is_ok() {
                let temp = path.with_extension(format!("{}.part", std::process::id()));
                if let Ok(mut f) = fs::OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .open(&temp)
                {
                    let ok = f
                        .write_all(&header)
                        .and_then(|_| f.write_all(p.buf.as_raw()))
                        .is_ok();
                    drop(f);
                    if ok && !cancel() {
                        let _ = fs::rename(&temp, &path);
                    }
                    let _ = fs::remove_file(temp);
                }
            }
        }
    }
    Ok(p)
}
// Merged 8-bit RGB PSD/PSB, planar raw or PackBits. Delegate other modes to ImageMagick.
pub(super) fn composite(mut b: &[u8]) -> Res<Pic> {
    fn take<'a>(b: &mut &'a [u8], n: usize) -> Res<&'a [u8]> {
        let (part, rest) = b.split_at_checked(n).ok_or("short PSD")?;
        *b = rest;
        Ok(part)
    }
    fn u32be(b: &mut &[u8]) -> Res<u32> {
        Ok(u32::from_be_bytes(take(b, 4)?.try_into()?))
    }
    let psb = match take(&mut b, 6)? {
        b"8BPS\0\x01" => false,
        b"8BPS\0\x02" => true,
        _ => return Err("PSD".into()),
    };
    take(&mut b, 6)?;
    if take(&mut b, 2)? != [0, 3] {
        return Err("channels".into());
    }
    let h = u32be(&mut b)?;
    let w = u32be(&mut b)?;
    check(w, h)?;
    if take(&mut b, 4)? != [0, 8, 0, 3] {
        return Err("mode".into());
    }
    for section in 0..3 {
        if psb && section == 2 && u32be(&mut b)? != 0 {
            return Err("PSB size".into());
        }
        let n = u32be(&mut b)?;
        take(&mut b, n as usize)?;
    }
    let rle = match take(&mut b, 2)? {
        [0, 0] => false,
        [0, 1] => true,
        _ => return Err("compression".into()),
    };
    let field = if psb { 4 } else { 2 };
    let sizes = take(&mut b, if rle { 3 * field * h as usize } else { 0 })?;
    let mut out = RgbaImage::from_pixel(w, h, image::Rgba([255; 4]));
    for c in 0..3 {
        for (y, line) in out.rows_mut().enumerate() {
            let mut pixels = line;
            if !rle {
                for (p, v) in pixels.zip(take(&mut b, w as usize)?) {
                    p[c] = *v
                }
                continue;
            }
            let j = field * (c * h as usize + y);
            let mut row = take(
                &mut b,
                if psb {
                    u32::from_be_bytes(sizes[j..j + 4].try_into()?) as usize
                } else {
                    u16::from_be_bytes([sizes[j], sizes[j + 1]]) as usize
                },
            )?;
            while !row.is_empty() {
                let run = take(&mut row, 1)?[0];
                match run {
                    128 => (),
                    0..=127 => {
                        for v in take(&mut row, run as usize + 1)? {
                            pixels.next().ok_or("long row")?[c] = *v
                        }
                    }
                    _ => {
                        let v = take(&mut row, 1)?[0];
                        for _ in 0..257 - run as usize {
                            pixels.next().ok_or("long row")?[c] = v
                        }
                    }
                }
            }
            if pixels.next().is_some() {
                return Err("short row".into());
            }
        }
    }
    Ok(still(out))
}
#[test]
fn disk_roundtrip() {
    let root = std::env::temp_dir().join(format!("wv65-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let i = Item::file(root.join("p.png"));
    RgbaImage::new(128, 128).save(&i.path).unwrap();
    let run = || quick_view(&i, (64, 64), &root, disk_epoch(), || false).unwrap();
    let a = run();
    assert_eq!(a.source, Some((128, 128)));
    assert_eq!(run().buf, a.buf);
    let f = fs::read_dir(&root)
        .unwrap()
        .flatten()
        .find(|e| ext(&e.path()) == "frame")
        .unwrap()
        .path();
    fs::write(&f, b"x").unwrap();
    assert_eq!(run().buf, a.buf);
    assert!(f.metadata().unwrap().len() > 28);
    RgbaImage::new(100, 100).save(&i.path).unwrap();
    assert_eq!(run().source, None);
    remove_views(&root);
    assert!(!f.exists());
    fs::remove_dir_all(root).unwrap()
}
#[test]
fn psd() {
    let mut b = b"8BPS\0\x01\0\0\0\0\0\0\0\x03".to_vec();
    b.extend([0, 0, 0, 1, 0, 0, 0, 2, 0, 8, 0, 3]);
    b.extend([0; 12]);
    b.extend([0, 1, 0, 2, 0, 2, 0, 2, 255, 11, 255, 22, 255, 33]);
    assert_eq!(
        composite(&b).unwrap().buf.get_pixel(1, 0).0,
        [11, 22, 33, 255]
    );
    b.pop();
    assert!(composite(&b).is_err())
}

#[test]
fn psb_packbits() {
    let mut data = b"8BPS\0\x02".to_vec();
    data.extend([0; 6]);
    data.extend([0, 3, 0, 0, 0, 1, 0, 0, 0, 2, 0, 8, 0, 3]);
    data.extend([0; 16]);
    data.extend([0, 1]);
    for _ in 0..3 {
        data.extend(2u32.to_be_bytes())
    }
    data.extend([255, 20, 255, 42, 255, 99]);
    assert_eq!(
        composite(&data).unwrap().buf.get_pixel(1, 0).0,
        [20, 42, 99, 255]
    );
    data.pop();
    assert!(composite(&data).is_err())
}
