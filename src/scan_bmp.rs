//! Windows BITMAPINFOHEADER, BI_RGB, BGR24 and BGRX32.
//! Stream complete scanlines directly to their final RGBA rows.
use super::*;
use std::io::{Seek, SeekFrom};
pub(super) fn file(item: &Item, cancel: &dyn Fn() -> bool) -> Res<Pic> {
    let mut f = fs::File::open(&item.path)?;
    let len = f.metadata()?.len();
    decode(&mut f, len, cancel)
}
pub(super) fn decode(
    f: &mut (impl Read + Seek + Send),
    len: u64,
    cancel: &dyn Fn() -> bool,
) -> Res<Pic> {
    let mut hdr = [0; 54];
    f.read_exact(&mut hdr)?;
    let u = |i| u32::from_le_bytes(hdr[i..i + 4].try_into().unwrap());
    let offset = u(10) as u64;
    let w = u(18);
    let signed = u(22) as i32;
    let h = signed.unsigned_abs();
    check(w, h)?;
    if &hdr[..2] != b"BM" || offset < 54 || u(14) != 40 || hdr[26..28] != [1, 0] || u(30) != 0 {
        return Err("BMP header".into());
    }
    let c = match &hdr[28..30] {
        [24, 0] => 3,
        [32, 0] => 4,
        _ => return Err("BMP depth".into()),
    };
    let stride = (w as usize * c + 3) & !3;
    if offset + stride as u64 * h as u64 > len {
        return Err("BMP truncated".into());
    }
    f.seek(SeekFrom::Start(offset))?;
    let mut out = RgbaImage::new(w, h);
    let block = (512 * 1024 / stride).max(1).min(h as usize);
    let mut rows = out.as_mut().chunks_exact_mut(w as usize * 4);
    let mut convert = |data: &[u8]| -> Res<()> {
        for line in data.chunks_exact(stride) {
            let dst = if signed < 0 {
                rows.next()
            } else {
                rows.next_back()
            }
            .ok_or("BMP rows")?;
            bgr(&line[..w as usize * c], c, dst);
        }
        Ok(())
    };
    let mut buf = vec![0; block * stride];
    if stride * h as usize >= 4 << 20 {
        stream::pipeline(
            stride * h as usize,
            buf,
            |data| Ok(f.read_exact(data)?),
            |mut blocks| {
                for _ in (0..h as usize).step_by(block) {
                    if cancel() {
                        return Err("cancelled".into());
                    }
                    convert(blocks.next()?)?;
                }
                Ok(())
            },
        )?;
        return Ok(still(out));
    }
    for start in (0..h as usize).step_by(block) {
        if cancel() {
            return Err("cancelled".into());
        }
        let data = &mut buf[..block.min(h as usize - start) * stride];
        f.read_exact(data)?;
        convert(data)?;
    }
    Ok(still(out))
}
fn bgr(src: &[u8], c: usize, dst: &mut [u8]) {
    #[cfg(target_arch = "x86_64")]
    let n = if std::is_x86_feature_detected!("ssse3") {
        // Each load/store stays within its scanline, including short tails.
        unsafe { expand(src, c, dst) }
    } else {
        0
    };
    #[cfg(not(target_arch = "x86_64"))]
    let n = 0;
    for (p, q) in src[n * c..]
        .chunks_exact(c)
        .zip(dst[n * 4..].chunks_exact_mut(4))
    {
        q.copy_from_slice(&[p[2], p[1], p[0], 255])
    }
}
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "ssse3")]
unsafe fn expand(src: &[u8], c: usize, dst: &mut [u8]) -> usize {
    use std::arch::x86_64::*;
    let mask = if c == 3 {
        _mm_setr_epi8(2, 1, 0, -1, 5, 4, 3, -1, 8, 7, 6, -1, 11, 10, 9, -1)
    } else {
        _mm_setr_epi8(2, 1, 0, -1, 6, 5, 4, -1, 10, 9, 8, -1, 14, 13, 12, -1)
    };
    let mut i = 0;
    while i * c + 16 <= src.len() && i * 4 + 16 <= dst.len() {
        let v = _mm_loadu_si128(src.as_ptr().add(i * c).cast());
        let rgba = _mm_or_si128(_mm_shuffle_epi8(v, mask), _mm_set1_epi32(-16777216));
        _mm_storeu_si128(dst.as_mut_ptr().add(i * 4).cast(), rgba);
        i += 4
    }
    i
}
#[test]
fn orientation_and_padding() {
    for c in [3, 4] {
        for w in 1..35i32 {
            for h in [-7i32, 7] {
                let mut data = vec![0; 54];
                data[..2].copy_from_slice(b"BM");
                data[10] = 54;
                data[14] = 40;
                data[18] = w as u8;
                data[22..26].copy_from_slice(&h.to_le_bytes());
                data[26] = 1;
                data[28] = c * 8;
                for y in 0..7 {
                    for x in 0..w {
                        data.extend_from_slice(&[88, y, x as u8, 0][..c as usize]);
                    }
                    while (data.len() - 54) % 4 != 0 {
                        data.push(0)
                    }
                }
                let n = data.len();
                let p = decode(&mut Cursor::new(&data), n as u64, &|| false).unwrap();
                for (x, y, px) in p.buf.enumerate_pixels() {
                    assert_eq!(
                        px.0,
                        [x as u8, if h < 0 { y } else { 6 - y } as u8, 88, 255]
                    );
                }
                assert!(decode(&mut Cursor::new(&data), n as u64 - 1, &|| false).is_err());
            }
        }
    }
}
