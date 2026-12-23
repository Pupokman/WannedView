use super::*;
pub(super) fn dib(data: &[u8]) -> Res<Pic> {
    let mut d = image::codecs::bmp::BmpDecoder::new_without_file_header(Cursor::new(data))?;
    let (w, h) = d.dimensions();
    check(w, h)?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(512 * 1024 * 1024);
    d.set_limits(limits)?;
    Ok(still(DynamicImage::from_decoder(d)?.into_rgba8()))
}
#[test]
fn dib_roundtrip() {
    let rgb = image::RgbImage::from_pixel(7, 3, image::Rgb([7, 123, 80]));
    let mut dst = Cursor::new(vec![]);
    rgb.write_to(&mut dst, F::Bmp).unwrap();
    assert_eq!(
        dib(&dst.get_ref()[14..]).unwrap().buf.get_pixel(6, 2).0,
        [7, 123, 80, 255]
    );
}

// X11's byte-oriented format stores the left pixel in the least significant bit.
pub(super) fn xbm(data: &[u8]) -> Res<Pic> {
    let text = std::str::from_utf8(data)?;
    let (hdr, tail) = text.split_once('{').ok_or("XBM")?;
    if !hdr.contains("char") || hdr.contains("short") {
        return Err("XBM variant".into());
    }
    let dim = |suffix: &str| {
        hdr.lines().find_map(|line| {
            let mut it = line.split_whitespace();
            if it.next()? == "#define" && it.next()?.ends_with(suffix) {
                it.next()?.parse::<u32>().ok()
            } else {
                None
            }
        })
    };
    let (w, h) = (
        dim("_width").ok_or("XBM width")?,
        dim("_height").ok_or("XBM height")?,
    );
    check(w, h)?;
    let body = tail.split_once('}').ok_or("XBM data")?.0;
    let mut values = body.split(',').map(str::trim).filter(|v| !v.is_empty());
    if body.len() < (w.div_ceil(8) * h) as usize {
        return Err("short XBM".into());
    }
    let mut out = RgbaImage::new(w, h);
    for row in out.as_mut().chunks_exact_mut(4 * w as usize) {
        for block in row.chunks_mut(32) {
            let v = values.next().ok_or("short XBM")?;
            let byte = u8::from_str_radix(
                v.strip_prefix("0x")
                    .or_else(|| v.strip_prefix("0X"))
                    .ok_or("hex")?,
                16,
            )?;
            for (i, p) in block.chunks_exact_mut(4).enumerate() {
                let a = if byte & (1 << i) == 0 { 255 } else { 0 };
                p.copy_from_slice(&[a, a, a, 255]);
            }
        }
    }
    if values.next().is_some() {
        return Err("XBM length".into());
    }
    Ok(still(out))
}
pub(super) fn xpm(data: &[u8]) -> Res<Pic> {
    let text = std::str::from_utf8(data)?;
    let mut lines = text.lines().filter_map(|line| {
        line.trim_start()
            .strip_prefix('"')?
            .split_once('"')
            .map(|x| x.0)
    });
    let mut nums = lines
        .next()
        .ok_or("XPM header")?
        .split_whitespace()
        .map(str::parse::<u32>);
    let [w, h, count, cpp] = [
        nums.next().ok_or("width")??,
        nums.next().ok_or("height")??,
        nums.next().ok_or("colors")??,
        nums.next().ok_or("cpp")??,
    ];
    check(w, h)?;
    if !(1..=4).contains(&cpp)
        || !(1..=65536).contains(&count)
        || u64::from(w) * u64::from(h) * u64::from(cpp) > data.len() as u64
    {
        return Err("XPM limits".into());
    }
    let cpp = cpp as usize;
    let mut map = std::collections::HashMap::new();
    for _ in 0..count {
        let line = lines.next().ok_or("XPM palette")?;
        if !line.is_ascii() || line.contains('\\') {
            return Err("XPM variant".into());
        }
        let (key, spec) = line.split_at_checked(cpp).ok_or("key")?;
        let mut parts = spec.split_whitespace();
        if parts.next() != Some("c") {
            return Err("XPM colors".into());
        }
        let color = parts.next().ok_or("XPM color")?;
        let value = if color.eq_ignore_ascii_case("None") {
            [0; 4]
        } else {
            let hex = color.strip_prefix('#').ok_or("named color")?;
            if hex.len() != 6 {
                return Err("XPM color".into());
            }
            let [_, r, g, b] = u32::from_str_radix(hex, 16)?.to_be_bytes();
            [r, g, b, 255]
        };
        map.insert(key.as_bytes(), value);
    }
    let mut out = RgbaImage::new(w, h);
    for row in out.as_mut().chunks_exact_mut(4 * w as usize) {
        let line = lines.next().ok_or("short XPM")?.as_bytes();
        if line.len() != w as usize * cpp {
            return Err("XPM width".into());
        }
        for (p, key) in row.chunks_exact_mut(4).zip(line.chunks_exact(cpp)) {
            p.copy_from_slice(map.get(key).ok_or("XPM key")?);
        }
    }
    Ok(still(out))
}
#[test]
fn x11_images() {
    let b =
        xbm(b"#define a_width 9\n#define a_height 1\nstatic char a_bits[]={0x01,0x01};").unwrap();
    assert_eq!(b.buf[(0, 0)][0], 0);
    assert_eq!(b.buf[(1, 0)][0], 255);
    assert_eq!(b.buf[(8, 0)][0], 0);
    let p = xpm(b"\"2 1 2 1\",\n\"  c None\",\n\"a c #109ABA\",\n\"a \"").unwrap();
    assert_eq!(p.buf[(0, 0)].0, [16, 154, 186, 255]);
    assert_eq!(p.buf[(1, 0)][3], 0);
    assert!(xpm(b"\"2 2 1 9\"").is_err());
}
