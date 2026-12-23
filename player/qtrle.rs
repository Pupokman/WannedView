// SPDX-License-Identifier: LGPL-2.1-or-later
// QuickTime Animation, Rust port of the 16/24/32-bit paths in FFmpeg 8.0.1
// libavcodec/qtrle.c, Copyright (C) 2004 The FFmpeg project.
// Store native-endian RGB555 or packed RGB24 / ARGB. Unchanged rows and skipped
// pixels retain the last frame. On error callers must discard the whole state.
pub struct Decoder {
    w: usize,
    h: usize,
    pub bytes: usize,
    pub(super) storage: Vec<u8>,
    valid: bool,
}
impl Decoder {
    pub fn new(w: i32, h: i32, bits: i32) -> Option<Self> {
        if !matches!(bits, 16 | 24 | 32)
            || w <= 0
            || h <= 0
            || w > 32768
            || h > 32768
            || w as i64 * h as i64 > 8192 * 8192
        {
            return None;
        }
        let (w, h, bytes) = (w as usize, h as usize, (bits / 8) as usize);
        // Up to 63 extra bytes let ARGB stores begin on a cache line even
        // when Vec<u8> is only naturally aligned. Never pad between rows.
        let capacity = w * h * bytes + if bytes == 4 && w % 16 == 0 { 63 } else { 0 };
        let mut pixels = Vec::new();
        pixels.try_reserve_exact(capacity).ok()?;
        pixels.resize(capacity, 0);
        Some(Self {
            w,
            h,
            bytes,
            storage: pixels,
            valid: false,
        })
    }
    #[inline]
    fn offset(&self) -> usize {
        if self.bytes == 4 && self.w % 16 == 0 {
            self.storage.as_ptr().align_offset(64)
        } else {
            0
        }
    }
    pub fn pixels(&self) -> &[u8] {
        let off = self.offset();
        &self.storage[off..off + self.w * self.h * self.bytes]
    }
    pub fn reset(&mut self) {
        self.valid = false;
        self.storage.fill(0);
    }
    pub fn decode(&mut self, packet: &[u8]) -> Option<()> {
        if packet.len() < 8 {
            return (self.valid && packet.len() >= 4).then_some(());
        }
        let size = u32::from_be_bytes(packet[..4].try_into().ok()?) as usize & 0x3fff_ffff;
        let mut data = packet.get(6..size)?;
        let (start, count) = if packet[5] & 8 != 0 {
            let header = take(&mut data, 8)?;
            (
                u16::from_be_bytes([header[0], header[1]]) as usize,
                u16::from_be_bytes([header[4], header[5]]) as usize,
            )
        } else {
            (0, self.h)
        };
        if start + count > self.h || (!self.valid && (start != 0 || count != self.h)) {
            return None;
        }
        let stride = self.w * self.bytes;
        let off = self.offset();
        let rows = &mut self.storage[off + start * stride..off + (start + count) * stride];
        if self.bytes == 4 {
            #[cfg(target_arch = "x86_64")]
            if is_x86_feature_detected!("avx2") {
                unsafe { wide(data, rows, stride)? }
            } else {
                argb(data, rows, stride)?
            }
            #[cfg(not(target_arch = "x86_64"))]
            argb(data, rows, stride)?;
        } else if self.bytes == 2 {
            lines::<2, true>(data, rows, stride)?
        } else {
            lines::<3, true>(data, rows, stride)?
        }
        self.valid = true;
        Some(())
    }
}
#[inline]
fn take<'a>(input: &mut &'a [u8], len: usize) -> Option<&'a [u8]> {
    let (a, b) = input.split_at_checked(len)?;
    *input = b;
    Some(a)
}
#[inline]
fn byte(input: &mut &[u8]) -> Option<u8> {
    let (&v, rest) = input.split_first()?;
    *input = rest;
    Some(v)
}
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn wide(src: &[u8], pixels: &mut [u8], stride: usize) -> Option<()> {
    argb(src, pixels, stride)
}
#[inline(always)]
fn argb(src: &[u8], pixels: &mut [u8], stride: usize) -> Option<()> {
    // At 64:1 compression the packet consists mostly of long solid runs or
    // skips. Above half the raw size it is mostly literals. Both benefit
    // from a compact loop without row comparisons. The hint affects cost
    // only: both paths validate the same bounds and consume the same opcodes.
    if src.len() <= pixels.len() / 64 || src.len() >= pixels.len() / 2 {
        lines::<4, false>(src, pixels, stride)
    } else {
        lines::<4, true>(src, pixels, stride)
    }
}
#[inline(always)]
fn lines<const N: usize, const MIXED: bool>(
    mut src: &[u8],
    pixels: &mut [u8],
    stride: usize,
) -> Option<()> {
    // A row is reusable only when all its pixels came from the packet.
    // Include the end marker in the comparison. Two equal partial rows
    // can still produce different output because skipped pixels are retained.
    // Borrow one already decoded row, without allocating a cache.
    let mut last: Option<(&[u8], &[u8])> = None;
    for line in pixels.chunks_exact_mut(stride) {
        if MIXED {
            if let Some((commands, prev)) = last {
                if src.starts_with(commands) {
                    line.copy_from_slice(prev);
                    src = &src[commands.len()..];
                    continue;
                }
            }
        }
        let start = src;
        let mut pos = byte(&mut src)?.checked_sub(1)? as usize * N;
        let mut complete = pos == 0;
        if pos > stride {
            return None;
        }
        loop {
            let code = byte(&mut src)? as i8;
            match code {
                -1 => break,
                0 => {
                    complete = false;
                    pos += byte(&mut src)?.checked_sub(1)? as usize * N;
                    if pos > stride {
                        return None;
                    }
                }
                n => {
                    let end = pos + n.unsigned_abs() as usize * N;
                    let dest = line.get_mut(pos..end)?;
                    if n > 0 {
                        let input = take(&mut src, dest.len())?;
                        if N == 2 && cfg!(target_endian = "little") {
                            for (dst, src) in dest
                                .as_chunks_mut::<2>()
                                .0
                                .iter_mut()
                                .zip(input.as_chunks::<2>().0)
                            {
                                *dst = [src[1], src[0]];
                            }
                        } else if MIXED && n == 1 {
                            dest[..N].copy_from_slice(&input[..N]);
                        } else if MIXED && n == 2 {
                            dest[..2 * N].copy_from_slice(&input[..2 * N]);
                        } else {
                            dest.copy_from_slice(input);
                        }
                    } else {
                        let mut color: [u8; N] = take(&mut src, N)?.try_into().ok()?;
                        if N == 2 && cfg!(target_endian = "little") {
                            color.swap(0, 1)
                        }
                        let pixels = dest.as_chunks_mut::<N>().0;
                        // Pairs of overlapping fills avoid a scalar tail. Both
                        // writes remain inside this run even on unaligned rows.
                        if MIXED && N == 4 && pixels.len() < 32 {
                            let end = pixels.len();
                            match end {
                                2..=3 => {
                                    pixels[..2].fill(color);
                                    pixels[end - 2..].fill(color);
                                }
                                4..=7 => {
                                    pixels[..4].fill(color);
                                    pixels[end - 4..].fill(color);
                                }
                                8..=15 => {
                                    pixels[..8].fill(color);
                                    pixels[end - 8..].fill(color);
                                }
                                _ => {
                                    pixels[..16].fill(color);
                                    pixels[end - 16..].fill(color);
                                }
                            }
                        } else if N == 4 && !MIXED && pixels.len() == 128 {
                            pixels[..128].fill(color);
                        } else {
                            pixels.fill(color);
                        }
                    }
                    pos = end;
                }
            }
        }
        if MIXED {
            let consumed = start.len() - src.len();
            // Avoid comparing nearly raw rows, where checking the command
            // stream would cost about as much as copying the literal pixels.
            last = if complete && pos == stride && consumed < stride / 2 {
                Some((&start[..consumed], line))
            } else {
                None
            };
        }
    }
    Some(())
}
#[cfg(test)]
mod tests {
    use super::*;
    fn packet(body: &[u8]) -> Vec<u8> {
        let mut p = ((6 + body.len()) as u32).to_be_bytes().to_vec();
        p.extend([0, 0]);
        p.extend(body);
        p
    }
    #[test]
    fn rgb555_literals_runs_and_delta() {
        let mut d = Decoder::new(4, 1, 16).unwrap();
        d.decode(&packet(&[1, 2, 0x7c, 0, 3, 0xe0, 254, 0, 31, 255, 0]))
            .unwrap();
        d.decode(&packet(&[2, 1, 0x7f, 0xff, 255, 0])).unwrap();
        let values: Vec<_> = d
            .pixels()
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_ne_bytes)
            .collect();
        assert_eq!(values, [0x7c00, 0x7fff, 31, 31]);
        assert!(d.decode(&packet(&[1, 4, 0, 1, 2, 3, 4, 5, 6])).is_none());
    }
    #[test]
    fn aligned_argb_preserves_exact_length() {
        for w in [15, 16, 128, 642, 1280] {
            let d = Decoder::new(w, 3, 32).unwrap();
            if w % 16 == 0 {
                assert_eq!(d.pixels().as_ptr().align_offset(64), 0)
            }
            assert_eq!(d.pixels().len(), w as usize * 12);
            assert!(d.storage.len() <= d.pixels().len() + 63);
        }
    }
    #[test]
    fn delta_skip_and_duplicate() {
        let mut d = Decoder::new(4, 1, 24).unwrap();
        d.decode(&packet(&[1, 252, 11, 22, 33, 255, 0])).unwrap();
        d.decode(&packet(&[2, 1, 7, 8, 9, 0, 2, 1, 1, 2, 3, 255, 0]))
            .unwrap();
        d.decode(&packet(&[0])).unwrap();
        assert_eq!(d.pixels(), [11, 22, 33, 7, 8, 9, 11, 22, 33, 1, 2, 3]);
        d.reset();
        assert!(d.decode(&packet(&[0])).is_none())
    }
    #[test]
    fn malformed() {
        assert!(Decoder::new(32768, 32768, 32).is_none());
        let mut d = Decoder::new(2, 1, 32).unwrap();
        for b in [
            &[0, 255][..],
            &[1, 253, 1, 2, 3, 4, 255],
            &[1, 1, 9],
            &[1, 0, 0, 255],
            &[4, 255],
        ] {
            assert!(d.decode(&packet(b)).is_none())
        }
        let ok = packet(&[1, 254, 1, 2, 3, 4, 255, 0]);
        for n in 0..ok.len() {
            assert!(d.decode(&ok[..n]).is_none())
        }
        d.decode(&ok).unwrap();
        assert_eq!(d.pixels(), [1, 2, 3, 4, 1, 2, 3, 4])
    }
    #[test]
    fn maximum_run() {
        let mut d = Decoder::new(128, 1, 32).unwrap();
        d.decode(&packet(&[1, 128, 255, 1, 2, 3, 255, 0])).unwrap();
        assert!(d.pixels().chunks_exact(4).all(|p| p == [255, 1, 2, 3]))
    }
    #[test]
    fn argb_same_commands_with_skips_keep_each_rows_pixels() {
        let mut d = Decoder::new(32, 2, 32).unwrap();
        for row in [
            vec![2, 225, 17, 18, 19, 20, 255],
            vec![1, 252, 11, 12, 13, 14, 0, 2, 229, 17, 18, 19, 20, 255],
            vec![1, 225, 17, 18, 19, 20, 255],
        ] {
            d.decode(&packet(&[1, 224, 1, 2, 3, 4, 255, 1, 224, 5, 6, 7, 8, 255]))
                .unwrap();
            d.decode(&packet(&row.repeat(2))).unwrap();
            let skipped = if row[0] == 2 {
                0
            } else if row[1] == 252 {
                4
            } else {
                31
            };
            assert_eq!(&d.pixels()[skipped * 4..skipped * 4 + 4], &[1, 2, 3, 4]);
            assert_eq!(
                &d.pixels()[128 + skipped * 4..128 + skipped * 4 + 4],
                &[5, 6, 7, 8]
            );
            assert_eq!(&d.pixels()[40..44], &[17, 18, 19, 20]);
            assert_eq!(&d.pixels()[168..172], &[17, 18, 19, 20]);
        }
    }
    #[test]
    fn repeated_argb_lines_then_new_alpha_and_truncated_input() {
        let mut d = Decoder::new(16, 4, 32).unwrap();
        let mut body = [1, 240, 128, 10, 20, 30, 255].repeat(4);
        body[23] = 129;
        d.decode(&packet(&body)).unwrap();
        for (i, p) in d.pixels().chunks_exact(4).enumerate() {
            assert_eq!(p, [if i < 48 { 128 } else { 129 }, 10, 20, 30])
        }
        for len in 7..body.len() {
            let mut d = Decoder::new(16, 4, 32).unwrap();
            assert!(d.decode(&packet(&body[..len])).is_none())
        }
    }
    #[test]
    fn argb_all_run_lengths_and_unaligned_boundaries() {
        for n in 2..=128 {
            let mut d = Decoder::new(n + 2, 3, 32).unwrap();
            let row = [
                1,
                1,
                1,
                2,
                3,
                4,
                (-n) as u8,
                17,
                18,
                19,
                20,
                1,
                5,
                6,
                7,
                8,
                255,
            ];
            let commands = row.repeat(3);
            d.decode(&packet(&commands)).unwrap();
            let mut other = vec![0; d.pixels().len()];
            lines::<4, true>(&commands, &mut other, (n as usize + 2) * 4).unwrap();
            assert_eq!(other, d.pixels());
            lines::<4, false>(&commands, &mut other, (n as usize + 2) * 4).unwrap();
            assert_eq!(other, d.pixels());
            for line in d.pixels().chunks_exact((n as usize + 2) * 4) {
                assert_eq!(&line[..4], &[1, 2, 3, 4]);
                assert!(line[4..line.len() - 4]
                    .chunks_exact(4)
                    .all(|p| p == [17, 18, 19, 20]));
                assert_eq!(&line[line.len() - 4..], &[5, 6, 7, 8]);
            }
        }
    }
}
