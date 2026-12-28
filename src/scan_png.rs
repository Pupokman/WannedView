//! Noninterlaced RGB8/RGBA8 PNG. IDAT payloads borrow the input, zlib
//! inflates into a reusable strip. Filters need only one reconstructed row.
//! Leave animation, palettes, transparency keys and EXIF to the full reader.
use super::{
    check,
    stream::{self, Scanlines},
    Pic, Res,
};
use flate2::{Decompress, FlushDecompress, Status};
pub(super) struct Rows<'a> {
    input: std::vec::IntoIter<&'a [u8]>,
    current: &'a [u8],
    inflate: Decompress,
    done: bool,
    strip: Vec<u8>,
    cursor: usize,
    valid: usize,
    last: Vec<u8>,
    remaining: usize,
    pub w: u32,
    pub h: u32,
    pub channels: usize,
}
fn word(b: &[u8]) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(..4)?.try_into().ok()?))
}
impl<'a> Rows<'a> {
    pub fn picture(
        mut self,
        thumb: bool,
        target: (u32, u32),
        cancel: &dyn Fn() -> bool,
    ) -> Res<Pic> {
        let (w, h, channels) = (self.w, self.h, self.channels);
        if self.remaining < 4 << 20 {
            return stream::picture(w, h, channels, &mut self, thumb, target, cancel);
        }
        let mut last = std::mem::take(&mut self.last);
        let size = self.strip.len();
        let pic = stream::pipeline(
            self.remaining,
            std::mem::take(&mut self.strip),
            |block| {
                std::mem::swap(&mut self.strip, block);
                let n = self.strip.len();
                self.fill(n)?;
                if self.valid != n {
                    return Err("PNG short image".into());
                }
                self.remaining -= n;
                self.cursor = n;
                std::mem::swap(&mut self.strip, block);
                Ok(())
            },
            |blocks| {
                let mut rows = Filtered {
                    blocks,
                    last: &mut last,
                    cursor: size,
                    channels,
                };
                stream::picture(w, h, channels, &mut rows, thumb, target, cancel)
            },
        )?;
        // The two strip buffers have been released. Only the trailer probe
        // needs one byte of scratch space.
        self.strip.push(0);
        self.end()?;
        Ok(pic)
    }
    pub fn new(bytes: &'a [u8]) -> Option<Self> {
        let mut bytes = bytes.strip_prefix(b"\x89PNG\r\n\x1a\n")?;
        let mut chunks = Vec::new();
        let mut spec = None;
        let mut ended = false;
        let mut closed = false;
        for _ in 0..16384 {
            let n = word(bytes)? as usize;
            if n > bytes.len().checked_sub(12)? {
                return None;
            }
            let kind = bytes.get(4..8)?;
            let body = bytes.get(8..8 + n)?;
            if crc32fast::hash(&bytes[4..8 + n]) != word(&bytes[8 + n..])? {
                return None;
            }
            bytes = &bytes[12 + n..];
            if spec.is_none() && kind != b"IHDR" {
                return None;
            }
            match kind {
                b"IHDR" if spec.is_none() && n == 13 && body[8] == 8 && body[10..] == [0, 0, 0] => {
                    let w = word(body)?;
                    let h = word(&body[4..])?;
                    check(w, h).ok()?;
                    let channels = match body[9] {
                        2 => 3,
                        6 => 4,
                        _ => return None,
                    };
                    spec = Some((w, h, channels));
                }
                b"IDAT" if !closed => {
                    if !body.is_empty() {
                        chunks.push(body)
                    }
                }
                b"IEND" if n == 0 && bytes.is_empty() => {
                    ended = true;
                    break;
                }
                b"acTL" | b"fcTL" | b"fdAT" | b"tRNS" | b"eXIf" => return None,
                _ if kind[0].is_ascii_lowercase() => closed |= !chunks.is_empty(),
                _ => return None,
            }
        }
        if !ended || chunks.is_empty() {
            return None;
        }
        let (w, h, channels) = spec?;
        let stride = w as usize * channels + 1;
        let remaining = stride * h as usize;
        let rows = ((256 * 1024) / stride).max(1).min(h as usize);
        Some(Self {
            input: chunks.into_iter(),
            current: &[],
            inflate: Decompress::new(true),
            done: false,
            strip: vec![0; rows * stride],
            cursor: 0,
            valid: 0,
            last: vec![0; stride - 1],
            remaining,
            w,
            h,
            channels,
        })
    }
    fn fill(&mut self, need: usize) -> Res<()> {
        self.valid = 0;
        self.cursor = 0;
        while self.valid < need && !self.done {
            if self.current.is_empty() {
                self.current = self.input.next().unwrap_or(&[])
            }
            let i = self.inflate.total_in();
            let o = self.inflate.total_out();
            let status = self.inflate.decompress(
                self.current,
                &mut self.strip[self.valid..need],
                FlushDecompress::None,
            )?;
            let used = (self.inflate.total_in() - i) as usize;
            let wrote = (self.inflate.total_out() - o) as usize;
            self.current = &self.current[used..];
            self.valid += wrote;
            self.done = status == Status::StreamEnd;
            if !self.done && used == 0 && wrote == 0 {
                return Err("PNG truncated IDAT".into());
            }
        }
        Ok(())
    }
}
struct Filtered<'a> {
    blocks: stream::Strips,
    last: &'a mut [u8],
    cursor: usize,
    channels: usize,
}
impl Scanlines for Filtered<'_> {
    fn row(&mut self) -> Res<&[u8]> {
        if self.cursor == self.blocks.current().len() {
            self.blocks.next()?;
            self.cursor = 0;
        }
        let start = self.cursor;
        self.cursor += self.last.len() + 1;
        let row = &self.blocks.current()[start..self.cursor];
        if self.channels == 3 {
            restore::<3>(row[0], &row[1..], self.last)?
        } else {
            restore::<4>(row[0], &row[1..], self.last)?
        }
        Ok(self.last)
    }
    fn end(&mut self) -> Res<()> {
        Ok(())
    }
}
impl super::stream::Scanlines for Rows<'_> {
    fn row(&mut self) -> Res<&[u8]> {
        if self.cursor == self.valid {
            if self.remaining == 0 {
                return Err("PNG height".into());
            }
            let n = self.remaining.min(self.strip.len());
            self.fill(n)?;
            if self.valid != n {
                return Err("PNG short image".into());
            }
            self.remaining -= n;
        }
        let pos = self.cursor;
        self.cursor += self.last.len() + 1;
        let flag = self.strip[pos];
        let delta = &self.strip[pos + 1..self.cursor];
        if self.channels == 3 {
            restore::<3>(flag, delta, &mut self.last)?
        } else {
            restore::<4>(flag, delta, &mut self.last)?
        }
        Ok(&self.last)
    }
    fn end(&mut self) -> Res<()> {
        if self.remaining != 0 || self.cursor != self.valid {
            return Err("PNG leftover rows".into());
        }
        // Let inflate consume and check the Adler trailer even if the final
        // row ended exactly at a strip or chunk boundary.
        self.fill(1)?;
        if self.valid != 0 || !self.done || !self.current.is_empty() || self.input.len() != 0 {
            return Err("PNG data after image".into());
        }
        Ok(())
    }
}
#[inline(always)]
fn pred(l: u8, u: u8, d: u8) -> u8 {
    // Nearest of left, up, diagonal to (l+u-d), ties prefer left, then up.
    let t = 3 * d as i16 - l as i16 - u as i16;
    let lo = l.min(u);
    let hi = l.max(u);
    if t <= lo as i16 {
        hi
    } else if t >= hi as i16 {
        lo
    } else {
        d
    }
}
fn restore<const C: usize>(filter: u8, delta: &[u8], row: &mut [u8]) -> Res<()> {
    debug_assert_eq!(delta.len(), row.len());
    match filter {
        0 => row.copy_from_slice(delta),
        1 => {
            let mut left = [0u8; C];
            for (px, src) in row.chunks_exact_mut(C).zip(delta.chunks_exact(C)) {
                for c in 0..C {
                    left[c] = left[c].wrapping_add(src[c]);
                    px[c] = left[c];
                }
            }
        }
        2 => {
            for (x, &v) in row.iter_mut().zip(delta) {
                *x = x.wrapping_add(v)
            }
        }
        3 => {
            let mut left = [0u8; C];
            for (px, src) in row.chunks_exact_mut(C).zip(delta.chunks_exact(C)) {
                for c in 0..C {
                    left[c] = src[c].wrapping_add(((px[c] as u16 + left[c] as u16) >> 1) as u8);
                    px[c] = left[c];
                }
            }
        }
        4 => {
            let mut left = [0u8; C];
            let mut diag = left;
            // When left == upper-left the prediction is exactly up. An
            // all-zero run then leaves the row intact, including any edges.
            for (span, src) in row.chunks_mut(C * 16).zip(delta.chunks(C * 16)) {
                if left == diag && src.len() == C * 16 && src.iter().fold(0u8, |a, b| a | b) == 0 {
                    left.copy_from_slice(&span[C * 15..]);
                    diag = left;
                    continue;
                }
                // For gradients, test a whole run at once. When left==up,
                // Paeth always selects up (independent of the diagonal).
                // Verify that each predicted pixel equals the next up pixel
                // before updating the row, including wrapping channels.
                if src.len() == C * 16 && left == span[..C] {
                    let mut mismatch = 0;
                    for i in 0..C * 15 {
                        mismatch |= span[i].wrapping_add(src[i]) ^ span[i + C];
                    }
                    if mismatch == 0 {
                        diag.copy_from_slice(&span[15 * C..]);
                        for (x, &v) in span.iter_mut().zip(src) {
                            *x = x.wrapping_add(v);
                        }
                        left.copy_from_slice(&span[15 * C..]);
                        continue;
                    }
                }
                for (px, diff) in span.chunks_exact_mut(C).zip(src.chunks_exact(C)) {
                    for c in 0..C {
                        let v = diff[c].wrapping_add(pred(left[c], px[c], diag[c]));
                        diag[c] = px[c];
                        left[c] = v;
                        px[c] = v;
                    }
                }
            }
        }
        _ => return Err("PNG filter".into()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream::Scanlines;
    #[test]
    fn pipelined_strips_and_cancellation() {
        let (w, h) = (1027, 1029);
        let pixels: Vec<u8> = (0..4 * w * h).map(|i| (i ^ i >> 8) as u8).collect();
        let mut data = vec![];
        {
            let mut enc = png::Encoder::new(&mut data, w, h);
            enc.set_color(png::ColorType::Rgba);
            enc.set_filter(png::Filter::Paeth);
            enc.write_header()
                .unwrap()
                .write_image_data(&pixels)
                .unwrap();
        }
        let rows = Rows::new(&data).unwrap();
        let pic = rows.picture(false, (0, 0), &|| false).unwrap();
        assert_eq!(pic.buf.into_raw(), pixels);
        let rows = Rows::new(&data).unwrap();
        assert!(rows.picture(false, (0, 0), &|| true).is_err());
        let mut rows = Rows::new(&data).unwrap();
        rows.input = Vec::new().into_iter();
        assert!(rows.picture(false, (0, 0), &|| false).is_err());
    }
    #[test]
    fn rgb_rgba_all_filters() {
        for c in [png::ColorType::Rgb, png::ColorType::Rgba] {
            for filter in [
                png::Filter::NoFilter,
                png::Filter::Sub,
                png::Filter::Up,
                png::Filter::Avg,
                png::Filter::Paeth,
                png::Filter::Adaptive,
            ] {
                let (w, h) = (367, 267);
                let n = w * c.samples();
                let pixels: Vec<u8> = (0..n * h)
                    .map(|j| {
                        if j / n % 3 == 0 {
                            0
                        } else {
                            ((j * 17) ^ (j >> 4) ^ (j / 3)) as u8
                        }
                    })
                    .collect();
                let mut data = Vec::new();
                {
                    let mut enc = png::Encoder::new(&mut data, w as u32, h as u32);
                    enc.set_color(c);
                    enc.set_filter(filter);
                    enc.write_header()
                        .unwrap()
                        .write_image_data(&pixels)
                        .unwrap();
                }
                let mut rows = Rows::new(&data).unwrap();
                for line in pixels.chunks_exact(n) {
                    assert_eq!(line, rows.row().unwrap())
                }
                rows.end().unwrap();
                let size = data.len();
                assert!(Rows::new(&data[..size - 1]).is_none());
                data[size - 15] ^= 1;
                assert!(Rows::new(&data).is_none());
            }
        }
    }
    #[test]
    fn paeth_exact() {
        for a in 0..=255i16 {
            for b in 0..=255i16 {
                for d in 0..=255i16 {
                    let p = a + b - d;
                    let dist = [(p - a).abs(), (p - b).abs(), (p - d).abs()];
                    let expected = if dist[0] <= dist[1].min(dist[2]) {
                        a
                    } else if dist[1] <= dist[2] {
                        b
                    } else {
                        d
                    };
                    assert_eq!(pred(a as u8, b as u8, d as u8), expected as u8);
                }
            }
        }
    }
}
