//! Direct RIFF PCM playback. Other WAVE formats stay on the general demuxer.
//! Only one aligned packet of decoded audio and a bounded input buffer are kept.
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};
pub(super) struct Wave {
    file: File,
    offset: u64,
    frames: u64,
    pos: u64,
    width: usize,
    float: bool,
    pub channels: usize,
    pub rate: u32,
    raw: Vec<u8>,
    pcm: Vec<i16>,
}
fn le16(a: &[u8]) -> u16 {
    u16::from_le_bytes([a[0], a[1]])
}
fn le32(a: &[u8]) -> u32 {
    u32::from_le_bytes([a[0], a[1], a[2], a[3]])
}
impl Wave {
    pub fn open(path: &Path) -> Option<Self> {
        let mut file = File::open(path).ok()?;
        let mut hdr = [0; 12];
        file.read_exact(&mut hdr).ok()?;
        if &hdr[..4] != b"RIFF" || &hdr[8..] != b"WAVE" {
            return None;
        }
        let end = le32(&hdr[4..]) as u64 + 8;
        if end > file.metadata().ok()?.len() {
            return None;
        }
        let mut pos = 12;
        let mut spec = None;
        let mut data = None;
        for _ in 0..256 {
            if pos == end {
                break;
            }
            if pos + 8 > end {
                return None;
            }
            file.seek(SeekFrom::Start(pos)).ok()?;
            let mut tag = [0; 8];
            file.read_exact(&mut tag).ok()?;
            let n = le32(&tag[4..]) as u64;
            let start = pos + 8;
            pos = start + n + (n & 1);
            if pos > end {
                return None;
            }
            match &tag[..4] {
                b"fmt " => {
                    if spec.is_some() || !matches!(n, 16 | 18 | 40) {
                        return None;
                    }
                    let mut buf = [0; 40];
                    file.read_exact(&mut buf[..n as usize]).ok()?;
                    let mut codec = le16(&buf);
                    let channels = le16(&buf[2..]) as usize;
                    let rate = le32(&buf[4..]);
                    let bits = le16(&buf[14..]);
                    let width = bits as usize / 8;
                    if !(1..=2).contains(&channels)
                        || !(8000..=192000).contains(&rate)
                        || le16(&buf[12..]) as usize != width * channels
                        || le32(&buf[8..]) as usize != rate as usize * width * channels
                    {
                        return None;
                    }
                    if codec == 0xfffe {
                        if n != 40
                            || le16(&buf[16..]) != 22
                            || le16(&buf[18..]) != bits
                            || buf[26..] != [0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113]
                        {
                            return None;
                        }
                        let mask = le32(&buf[20..]);
                        if mask != 0 && mask != if channels == 1 { 4 } else { 3 } {
                            return None;
                        }
                        codec = le16(&buf[24..]);
                    } else if n > 18 || le16(&buf[16..]) != 0 {
                        return None;
                    }
                    if !matches!((codec, bits), (1, 16 | 24 | 32) | (3, 32)) {
                        return None;
                    }
                    spec = Some((channels, rate, width, codec == 3));
                }
                b"data" => {
                    if data.replace((start, n)).is_some() {
                        return None;
                    }
                }
                b"LIST" if n >= 4 => {
                    let mut what = [0; 4];
                    file.read_exact(&mut what).ok()?;
                    if &what == b"wavl" {
                        return None;
                    }
                }
                _ => {}
            }
        }
        let (channels, rate, width, float) = spec?;
        let (offset, n) = data?;
        let stride = (width * channels) as u64;
        if pos != end || n == 0 || n % stride != 0 {
            return None;
        }
        let count = channels * ((rate as usize / 32).clamp(256, 4096));
        file.seek(SeekFrom::Start(offset)).ok()?;
        Some(Self {
            file,
            offset,
            frames: n / stride,
            pos: 0,
            channels,
            rate,
            width,
            float,
            pcm: vec![0; count],
            raw: vec![0; if width == 2 { 0 } else { count * 4 }],
        })
    }
    pub fn format(&self) -> crate::music::Format {
        use crate::music::Format;
        if self.float {
            Format::Float
        } else if self.width > 2 {
            Format::Int32
        } else {
            Format::Int16
        }
    }
    pub fn wide_block(&mut self, volume: i32) -> Result<Option<&[u8]>, ()> {
        let frames = (self.frames - self.pos).min((self.pcm.len() / self.channels) as u64);
        if frames == 0 {
            return Ok(None);
        }
        if self.width < 3 {
            return Err(());
        }
        let n = frames as usize * self.channels;
        let raw = &mut self.raw[..4 * n];
        // Read packed 24-bit samples at the far end to expand forward
        // without overwriting the next source sample.
        let start = n * (4 - self.width);
        self.file.read_exact(&mut raw[start..]).map_err(|_| ())?;
        self.pos += frames;
        if volume == 0 {
            raw.fill(0);
            return Ok(Some(raw));
        }
        if self.width == 3 {
            for i in 0..n {
                let j = start + 3 * i;
                let word = [0, raw[j], raw[j + 1], raw[j + 2]];
                raw[4 * i..4 * i + 4].copy_from_slice(&word);
            }
        }
        if self.float {
            let gain = volume as f32 / 100.;
            for word in raw.chunks_exact_mut(4) {
                let v = f32::from_le_bytes(word[..].try_into().unwrap());
                let sample = if v.is_finite() {
                    (v * gain).clamp(-1., 1.)
                } else {
                    0.
                };
                word.copy_from_slice(&sample.to_ne_bytes());
            }
        } else {
            crate::music::gain_wide(raw, volume)
        }
        Ok(Some(raw))
    }
    pub fn duration(&self) -> f64 {
        self.frames as f64 / self.rate as f64
    }
    pub fn seek(&mut self, t: f64) -> bool {
        if !t.is_finite() {
            return false;
        }
        let frame = ((t * self.rate as f64).round() as u64).min(self.frames);
        let at = self.offset + frame * (self.channels * self.width) as u64;
        if self.file.seek(SeekFrom::Start(at)).is_err() {
            return false;
        }
        self.pos = frame;
        true
    }
    pub fn block(&mut self) -> Result<Option<&mut [i16]>, ()> {
        let frames = (self.frames - self.pos).min((self.pcm.len() / self.channels) as u64);
        if frames == 0 {
            return Ok(None);
        }
        let n = frames as usize * self.channels;
        let dst = &mut self.pcm[..n];
        if self.width == 2 {
            // All i16 bit patterns are valid; this is the sole mutable borrow.
            let bytes =
                unsafe { std::slice::from_raw_parts_mut(dst.as_mut_ptr().cast::<u8>(), n * 2) };
            self.file.read_exact(bytes).map_err(|_| ())?;
            #[cfg(target_endian = "big")]
            for x in &mut *dst {
                *x = x.swap_bytes();
            }
        } else {
            let raw = &mut self.raw[..self.width * n];
            self.file.read_exact(raw).map_err(|_| ())?;
            if self.float {
                for (x, b) in dst.iter_mut().zip(raw.chunks_exact(4)) {
                    *x = (f32::from_le_bytes(b.try_into().unwrap()) * 32768.) as i16;
                }
            } else if self.width == 3 {
                for (x, b) in dst.iter_mut().zip(raw.chunks_exact(3)) {
                    *x = i16::from_le_bytes([b[1], b[2]]);
                }
            } else {
                for (x, b) in dst.iter_mut().zip(raw.chunks_exact(4)) {
                    *x = i16::from_le_bytes([b[2], b[3]]);
                }
            }
        }
        self.pos += frames;
        Ok(Some(dst))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wave_alignment_padding_and_bounds() {
        let p = std::env::temp_dir().join(format!("wv-wave26-{}.wav", std::process::id()));
        for (codec, bits) in [(1u16, 16u16), (1, 24), (1, 32), (3, 32)] {
            for ch in [1u16, 2] {
                let stride = bits / 8 * ch;
                let mut b = b"RIFF....WAVEJUNK\x01\0\0\0x\0fmt \x10\0\0\0".to_vec();
                for x in [codec, ch] {
                    b.extend(x.to_le_bytes())
                }
                b.extend(48000u32.to_le_bytes());
                b.extend((48000u32 * stride as u32).to_le_bytes());
                b.extend(stride.to_le_bytes());
                b.extend(bits.to_le_bytes());
                b.extend(b"data");
                b.extend((3001u32 * stride as u32).to_le_bytes());
                let values: Vec<i16> = (0..3001 * ch as i32).map(|x| (x * 9151) as i16).collect();
                for &x in &values {
                    if codec == 3 {
                        b.extend((x as f32 / 32768.).to_le_bytes())
                    } else {
                        b.extend_from_slice(
                            &((x as i32) << 16).to_le_bytes()[4 - bits as usize / 8..],
                        );
                    }
                }
                if b.len() & 1 != 0 {
                    b.push(0)
                }
                let len = b.len() as u32 - 8;
                b[4..8].copy_from_slice(&len.to_le_bytes());
                std::fs::write(&p, &b).unwrap();
                let mut w = Wave::open(&p).unwrap();
                let mut got = Vec::new();
                while let Some(z) = w.block().unwrap() {
                    got.extend_from_slice(z)
                }
                assert_eq!(values, got);
                assert!(w.seek(2999. / 48000.));
                assert_eq!(w.block().unwrap().unwrap(), &values[2999 * ch as usize..]);
                if bits > 16 {
                    assert!(w.seek(2999. / 48000.));
                    let out = w.wide_block(100).unwrap().unwrap();
                    let tail = &values[2999 * ch as usize..];
                    assert_eq!(out.len(), tail.len() * 4);
                    for (&sample, word) in tail.iter().zip(out.chunks_exact(4)) {
                        let expected = if codec == 3 {
                            (sample as f32 / 32768.).to_ne_bytes()
                        } else {
                            ((sample as i32) << 16).to_ne_bytes()
                        };
                        assert_eq!(word, expected);
                    }
                    assert!(w.seek(0.));
                    assert!(w.wide_block(0).unwrap().unwrap().iter().all(|&v| v == 0));
                }
                assert!(!w.seek(f64::NAN));
                drop(w);
                std::fs::write(&p, &b[..b.len() - 2]).unwrap();
                assert!(Wave::open(&p).is_none());
            }
        }
        std::fs::remove_file(p).unwrap();
    }
}
