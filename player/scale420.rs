// For software renderers only. Scale the three planes before SDL expands
// them to RGB. Hardware renderers consume the original decoded planes.
#[derive(Default)]
pub struct Scaler {
    map: Vec<(usize, u32)>,
    shape: (usize, usize),
    #[cfg(target_arch = "x86_64")]
    blocks: Vec<Block>,
    data: Vec<u8>,
}
fn axis(i: usize, src: usize, dst: usize) -> (usize, u32) {
    let fixed = ((2 * i + 1) * src * 128 + dst / 2) / dst - 128;
    let x = (fixed / 256).min(src - 2);
    (x, (fixed - x * 256) as u32)
}
impl Scaler {
    pub(crate) fn pixels(&self) -> &[u8] {
        &self.data
    }

    pub fn plane(&mut self, src: &[u8], w: usize, h: usize, dw: usize, dh: usize) -> Option<&[u8]> {
        self.pitched(src, w, h, w, dw, dh)
    }
    // Select a component from interleaved UV, or the high byte of P010.
    // Only fetch the pairs needed at display resolution. No full 8K
    // intermediate or per-frame deinterleave buffer is needed.
    pub(crate) fn component<const STEP: usize>(
        &mut self,
        src: &[u8],
        byte: usize,
        w: usize,
        h: usize,
        dw: usize,
        dh: usize,
    ) -> Option<&[u8]> {
        if !matches!(STEP, 2 | 4)
            || byte >= STEP
            || !(2..=8192).contains(&w)
            || !(2..=8192).contains(&h)
            || !(1..=w).contains(&dw)
            || !(1..=h).contains(&dh)
            || src.len() != w * h * STEP
        {
            return None;
        }
        if self.shape != (w, dw) {
            self.map.clear();
            self.map.extend((0..dw).map(|i| axis(i, w, dw)));
            #[cfg(target_arch = "x86_64")]
            self.blocks.clear();
            self.shape = (w, dw);
        }
        self.data.resize(dw * dh, 0);
        let pitch = w * STEP;
        for (j, out) in self.data.chunks_exact_mut(dw).enumerate() {
            let (y, b) = axis(j, h, dh);
            let top = &src[y * pitch..(y + 1) * pitch];
            let bottom = &src[(y + 1) * pitch..(y + 2) * pitch];
            for (pixel, &(x, a)) in out.iter_mut().zip(&self.map) {
                let i = x * STEP + byte;
                let t = u32::from(top[i]) * (256 - a) + u32::from(top[i + STEP]) * a;
                let u = u32::from(bottom[i]) * (256 - a) + u32::from(bottom[i + STEP]) * a;
                *pixel = ((t * (256 - b) + u * b + 32768) >> 16) as u8;
            }
        }
        Some(&self.data)
    }
    // Padding is part of the row stride, never of the sampled image.
    pub(crate) fn pitched(
        &mut self,
        src: &[u8],
        w: usize,
        h: usize,
        pitch: usize,
        dw: usize,
        dh: usize,
    ) -> Option<&[u8]> {
        if dw == 0
            || dh == 0
            || dw > w
            || dh > h
            || w < 2
            || h < 2
            || w > 8192
            || h > 8192
            || pitch < w
            || src.len() != pitch.checked_mul(h)?
        {
            return None;
        }
        let row = |r: usize| &src[r * pitch..r * pitch + w];
        self.data.resize(dw * dh, 0);
        // Exactly 4:1 maps each output centre halfway between the two
        // middle samples in both directions. Keep the same single round
        // as the general bilinear path and avoid the shuffle plan.
        #[cfg(target_arch = "x86_64")]
        if w == dw * 4 && h == dh * 4 && is_x86_feature_detected!("avx2") {
            for (j, out) in self.data.chunks_exact_mut(dw).enumerate() {
                let (top, bottom) = (row(4 * j + 1), row(4 * j + 2));
                // Each source row is four times the width of out.
                unsafe { quarter_line(top, bottom, out) };
            }
            return Some(&self.data);
        }
        if w == dw * 2 && h == dh * 2 {
            for (j, out) in self.data.chunks_exact_mut(dw).enumerate() {
                let (top, bottom) = (row(2 * j), row(2 * j + 1));
                let mut n = 0;
                #[cfg(target_arch = "x86_64")]
                if is_x86_feature_detected!("avx2") {
                    // Each input row has exactly twice the output width.
                    n = unsafe { half_line(top, bottom, out) };
                }
                for x in n..dw {
                    out[x] = ((top[2 * x] as u16
                        + top[2 * x + 1] as u16
                        + bottom[2 * x] as u16
                        + bottom[2 * x + 1] as u16
                        + 2)
                        >> 2) as u8;
                }
            }
        } else {
            if self.shape != (w, dw) {
                self.map.clear();
                self.map.extend((0..dw).map(|x| axis(x, w, dw)));
                #[cfg(target_arch = "x86_64")]
                {
                    self.blocks.clear();
                    if w >= 16 && w <= 4 * dw && is_x86_feature_detected!("avx2") {
                        for group in self.map.chunks_exact(8) {
                            let base = group[0].0.min(w - 16);
                            let right = if w > 2 * dw {
                                group[4].0.min(w - 16)
                            } else {
                                base
                            };
                            if group[3].0 + 1 >= base + 16 || group[7].0 + 1 >= right + 16 {
                                break;
                            }
                            let mut block = Block {
                                base,
                                right,
                                select: [0; 16],
                                weights: [0; 16],
                            };
                            for (i, &(x, a)) in group.iter().enumerate() {
                                let offset = (x - if i < 4 { base } else { right }) as u8;
                                block.select[2 * i] = offset;
                                block.select[2 * i + 1] = offset + 1;
                                block.weights[2 * i] = (256 - a) as i16;
                                block.weights[2 * i + 1] = a as i16;
                            }
                            self.blocks.push(block);
                        }
                    }
                }
                self.shape = (w, dw);
            }
            for (j, out) in self.data.chunks_exact_mut(dw).enumerate() {
                let (y, b) = axis(j, h, dh);
                let (r, s) = (row(y), row(y + 1));
                #[cfg(target_arch = "x86_64")]
                let n = if self.blocks.is_empty() {
                    0
                } else {
                    // A nonempty plan is created only after AVX2 detection, for this row width.
                    unsafe {
                        if w > 2 * dw {
                            bilinear::<true>(r, s, out, &self.blocks, b)
                        } else {
                            bilinear::<false>(r, s, out, &self.blocks, b)
                        }
                    }
                    self.blocks.len() * 8
                };
                #[cfg(not(target_arch = "x86_64"))]
                let n = 0;
                for (p, &(x, a)) in out[n..].iter_mut().zip(&self.map[n..]) {
                    let t = r[x] as u32 * (256 - a) + r[x + 1] as u32 * a;
                    let u = s[x] as u32 * (256 - a) + s[x + 1] as u32 * a;
                    *p = ((t * (256 - b) + u * b + 32768) >> 16) as u8;
                }
            }
        }
        Some(&self.data)
    }
}
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn half_line(a: &[u8], b: &[u8], out: &mut [u8]) -> usize {
    use std::arch::x86_64::*;
    let n = out.len() / 16 * 16;
    let ones = _mm256_set1_epi8(1);
    for x in (0..n).step_by(16) {
        let t = _mm256_loadu_si256(a.as_ptr().add(x * 2).cast());
        let u = _mm256_loadu_si256(b.as_ptr().add(x * 2).cast());
        let sum = _mm256_add_epi16(_mm256_maddubs_epi16(t, ones), _mm256_maddubs_epi16(u, ones));
        let avg = _mm256_srli_epi16::<2>(_mm256_add_epi16(sum, _mm256_set1_epi16(2)));
        let packed = _mm_packus_epi16(
            _mm256_castsi256_si128(avg),
            _mm256_extracti128_si256::<1>(avg),
        );
        _mm_storeu_si128(out.as_mut_ptr().add(x).cast(), packed);
    }
    n
}

#[test]
fn scaler_rounding_and_edges() {
    let mut scaler = Scaler::default();
    for (w, h, dw, dh) in [
        (34, 6, 17, 3),
        (1920, 1080, 960, 540),
        (1280, 720, 960, 540),
        (77, 45, 61, 29),
        (32, 32, 32, 31),
        (10, 12, 1, 1),
    ] {
        let input: Vec<u8> = (0..w * h)
            .map(|i| ((i * 191 + i / 3) % 256) as u8)
            .collect();
        let dst = scaler.plane(&input, w, h, dw, dh).unwrap();
        for j in 0..dh {
            for i in 0..dw {
                let x = (i as f64 + 0.5) * w as f64 / dw as f64 - 0.5;
                let y = (j as f64 + 0.5) * h as f64 / dh as f64 - 0.5;
                let base = y as usize * w + x as usize;
                let line = |n: usize| {
                    input[n] as f64 * (1. - x.fract())
                        + input[(n + 1).min(input.len() - 1)] as f64 * x.fract()
                };
                let v = line(base) * (1. - y.fract())
                    + line((base + w).min(input.len() - 1)) * y.fract();
                let d = (dst[j * dw + i] as f64 - v.round()).abs();
                assert!(d <= if w == 2 * dw && h == 2 * dh { 0. } else { 1. });
            }
        }
    }
    assert!(scaler.plane(&[0; 7], 4, 2, 2, 1).is_none());
}

#[cfg(target_arch = "x86_64")]
struct Block {
    base: usize,
    right: usize,
    select: [u8; 16],
    weights: [i16; 16],
}

// Match the scalar 8.8 coordinates and single rounding at the end.
// A pair of source rows contributes eight output samples per iteration.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn bilinear<const WIDE: bool>(
    top: &[u8],
    bottom: &[u8],
    out: &mut [u8],
    blocks: &[Block],
    b: u32,
) {
    use std::arch::x86_64::*;
    let fy = _mm256_set1_epi32(b as i32);
    let round = _mm256_set1_epi32(32768);
    for (dst, plan) in out.chunks_exact_mut(8).zip(blocks) {
        // Both loads fit because base <= row width - 16. Each output
        // chunk holds exactly eight bytes, including at the right edge.
        let mask = _mm_loadu_si128(plan.select.as_ptr().cast());
        let wx = _mm256_loadu_si256(plan.weights.as_ptr().cast());
        let row = |src: &[u8]| {
            let v = _mm_loadu_si128(src.as_ptr().add(plan.base).cast());
            let selected = if WIDE {
                let other = _mm_loadu_si128(src.as_ptr().add(plan.right).cast());
                _mm_unpacklo_epi64(
                    _mm_shuffle_epi8(v, mask),
                    _mm_shuffle_epi8(other, _mm_srli_si128::<8>(mask)),
                )
            } else {
                _mm_shuffle_epi8(v, mask)
            };
            _mm256_madd_epi16(_mm256_cvtepu8_epi16(selected), wx)
        };
        let (x, y) = (row(top), row(bottom));
        let v = _mm256_add_epi32(
            _mm256_slli_epi32::<8>(x),
            _mm256_mullo_epi32(_mm256_sub_epi32(y, x), fy),
        );
        let z = _mm256_srli_epi32::<16>(_mm256_add_epi32(v, round));
        let packed = _mm_packus_epi32(_mm256_castsi256_si128(z), _mm256_extracti128_si256::<1>(z));
        _mm_storel_epi64(dst.as_mut_ptr().cast(), _mm_packus_epi16(packed, packed));
    }
}

#[test]
fn exact_bilinear_with_odd_tails_and_resize() {
    let mut s = Scaler::default();
    for w in (2..=100).chain([1280, 1920, 3840, 2560, 2048, 319, 640, 16, 29]) {
        for dw in [
            w,
            w * 3 / 4,
            w / 2,
            (w / 2 + 1).min(w),
            w / 3 + 1,
            (w / 4).max(1),
            (w * 3 / 8).max(1),
            w - 1,
        ] {
            let h = 31;
            let dh = 23;
            let data: Vec<u8> = (0..w * h).map(|i| (i * 137 + i / 17) as u8).collect();
            let out = s.plane(&data, w, h, dw, dh).unwrap();
            for j in 0..dh {
                let (y, b) = axis(j, h, dh);
                for i in 0..dw {
                    let (x, a) = axis(i, w, dw);
                    let avg =
                        |r| data[r * w + x] as u32 * (256 - a) + data[r * w + x + 1] as u32 * a;
                    assert_eq!(
                        out[j * dw + i],
                        ((avg(y) * (256 - b) + avg(y + 1) * b + 32768u32) >> 16) as u8
                    );
                }
            }
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn quarter_line(a: &[u8], b: &[u8], out: &mut [u8]) {
    use std::arch::x86_64::*;
    let weights = _mm256_set1_epi32(0x00010100);
    let n = out.len() / 16 * 16;
    for x in (0..n).step_by(16) {
        let sum = |off: usize| {
            let row = |r: &[u8]| {
                _mm256_maddubs_epi16(_mm256_loadu_si256(r.as_ptr().add(off).cast()), weights)
            };
            let pairs = _mm256_add_epi16(row(a), row(b));
            let totals = _mm256_madd_epi16(pairs, _mm256_set1_epi16(1));
            _mm256_srli_epi32::<2>(_mm256_add_epi32(totals, _mm256_set1_epi32(2)))
        };
        let z = _mm256_permute4x64_epi64::<0xd8>(_mm256_packus_epi32(sum(x * 4), sum(x * 4 + 32)));
        let result = _mm_packus_epi16(_mm256_castsi256_si128(z), _mm256_extracti128_si256::<1>(z));
        _mm_storeu_si128(out.as_mut_ptr().add(x).cast(), result);
    }
    for x in n..out.len() {
        let i = x * 4 + 1;
        out[x] = ((a[i] as u16 + a[i + 1] as u16 + b[i] as u16 + b[i + 1] as u16 + 2) >> 2) as u8;
    }
}

#[test]
fn quarter_matches_fixed_point() {
    let mut scaler = Scaler::default();
    for dw in (1..64).chain([480, 960, 1023]) {
        let (w, h) = (dw * 4, 28);
        let input: Vec<_> = (0..w * h).map(|i| (i * 137 + i / 13) as u8).collect();
        let result = scaler.plane(&input, w, h, dw, h / 4).unwrap();
        for (i, &pixel) in result.iter().enumerate() {
            let (x, a) = axis(i % dw, w, dw);
            let (y, b) = axis(i / dw, h, h / 4);
            let row =
                |r: usize| input[r * w + x] as u32 * (256 - a) + input[r * w + x + 1] as u32 * a;
            assert_eq!(
                pixel as u32,
                (row(y) * (256 - b) + row(y + 1) * b + 32768) >> 16
            );
        }
    }
}

#[test]
fn padded_rows_match_packed() {
    let (w, h, pitch) = (1088, 96, 1152);
    let packed: Vec<u8> = (0..w * h).map(|n| (n * 31 + n / 73) as u8).collect();
    let mut padded = vec![255; pitch * h];
    for (a, b) in padded.chunks_exact_mut(pitch).zip(packed.chunks_exact(w)) {
        a[..w].copy_from_slice(b);
    }
    let mut x = Scaler::default();
    let mut y = Scaler::default();
    for (dw, dh) in [(544, 48), (272, 24), (328, 30), (109, 10)] {
        assert_eq!(
            x.pitched(&padded, w, h, pitch, dw, dh).unwrap(),
            y.plane(&packed, w, h, dw, dh).unwrap()
        );
    }
    assert!(x
        .pitched(&padded[..padded.len() - 1], w, h, pitch, 32, 16)
        .is_none());
    assert!(x.pitched(&padded, w, h, usize::MAX, 32, 16).is_none());
}

#[test]
fn interleaved_matches_planar() {
    let mut s = Scaler::default();
    let mut p = Scaler::default();
    for (w, h, dw, dh) in [
        (3840, 2160, 480, 270),
        (64, 32, 16, 8),
        (52, 34, 26, 17),
        (26, 20, 19, 17),
        (2, 2, 1, 1),
    ] {
        let raw: Vec<u8> = (0..w * h * 4)
            .map(|i| ((i * 13 + i / 9) % 256) as u8)
            .collect();
        for ch in [1, 3] {
            let planar: Vec<u8> = raw.chunks_exact(4).map(|v| v[ch]).collect();
            assert_eq!(
                s.component::<4>(&raw, ch, w, h, dw, dh),
                p.plane(&planar, w, h, dw, dh)
            );
            assert_eq!(
                s.plane(&planar, w, h, dw, dh),
                p.plane(&planar, w, h, dw, dh)
            );
        }
        let uv = &raw[..2 * w * h];
        for ch in [0, 1] {
            let planar: Vec<u8> = uv.chunks_exact(2).map(|v| v[ch]).collect();
            assert_eq!(
                s.component::<2>(uv, ch, w, h, dw, dh),
                p.plane(&planar, w, h, dw, dh)
            );
        }
        assert!(s.component::<2>(uv, 2, w, h, dw, dh).is_none());
        assert!(s.component::<2>(&uv[1..], 1, w, h, dw, dh).is_none());
    }
}
