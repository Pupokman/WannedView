// Wanned View: 8-bit AV1 unscaled subpixel prediction. Each lane is one
// output column. Eight rows replace the original 135 x 128 scratch matrix.
// SSE2 is part of the x86-64 baseline. No extra padding or alignment needed.
use super::*;
use crate::include::common::bitdepth::BitDepth8;
use std::arch::x86_64::*;

pub(super) enum Target<'a> {
    Picture(Rav1dPictureDataComponentOffset<'a>),
    Compound(&'a mut [i16]),
}

#[inline]
fn input<const N: usize>(s: &[u8]) -> __m128i {
    assert!(s.len() >= N && (N == 4 || N == 8));
    // SAFETY: both loads accept unaligned pointers and read exactly N bytes.
    unsafe {
        let v = if N == 8 {
            _mm_loadl_epi64(s.as_ptr().cast())
        } else {
            _mm_cvtsi32_si128(s.as_ptr().cast::<i32>().read_unaligned())
        };
        _mm_unpacklo_epi8(v, _mm_setzero_si128())
    }
}

#[inline]
fn horizontal<const N: usize>(s: &[u8], f: &[i8; 8]) -> __m128i {
    assert!(s.len() >= N + 7);
    // SAFETY: x86-64 supports SSE2. The AV1 filters sum to 64 and the
    // positive / negative partial sums times 255 fit in signed 16 bits.
    unsafe {
        let mut sum = _mm_set1_epi16(2);
        for j in 0..8 {
            sum = _mm_add_epi16(
                sum,
                _mm_mullo_epi16(input::<N>(&s[j..]), _mm_set1_epi16(f[j] as i16)),
            );
        }
        _mm_srai_epi16::<2>(sum)
    }
}

#[inline]
fn vertical<const N: usize, const SHIFT: i32>(
    rows: &[__m128i; 8],
    start: usize,
    f: &[i8; 8],
) -> __m128i {
    // SAFETY: SSE2 is available. Vertical products need 32-bit accumulators.
    unsafe {
        let mut lo = _mm_set1_epi32(1 << (SHIFT - 1));
        let mut hi = lo;
        for j in [0, 2, 4, 6] {
            let a = rows[(start + j) & 7];
            let b = rows[(start + j + 1) & 7];
            let c = _mm_set1_epi32((f[j] as u16 as i32) | ((f[j + 1] as i32) << 16));
            lo = _mm_add_epi32(lo, _mm_madd_epi16(_mm_unpacklo_epi16(a, b), c));
            if N == 8 {
                hi = _mm_add_epi32(hi, _mm_madd_epi16(_mm_unpackhi_epi16(a, b), c));
            }
        }
        _mm_packs_epi32(_mm_srai_epi32::<SHIFT>(lo), _mm_srai_epi32::<SHIFT>(hi))
    }
}

#[inline(never)]
pub(super) fn predict<const N: usize>(
    mut output: Target<'_>,
    src: Rav1dPictureDataComponentOffset,
    w: usize,
    h: usize,
    fh: Option<&[i8; 8]>,
    fv: Option<&[i8; 8]>,
) {
    assert!((N == 4 || N == 8) && w % N == 0);
    if N == 8 && w % 16 == 0 && is_x86_feature_detected!("avx2") {
        // SAFETY: full groups of 16 and AVX2 checked at runtime.
        return unsafe { wide(output, src, w, h, fh, fv) };
    }
    let stride = src.pixel_stride::<BitDepth8>();
    let compound = matches!(output, Target::Compound(_));
    let extra = if fv.is_some() { 7 } else { 0 };
    for x in (0..w).step_by(N) {
        // SAFETY: SSE2 is available. Slice guards below cover all loads and stores.
        let mut rows = [unsafe { _mm_setzero_si128() }; 8];
        for r in 0..h + extra {
            let line = src + x + (r as isize - if extra == 0 { 0 } else { 3 }) * stride;
            let mid = if let Some(f) = fh {
                horizontal::<N>(&(line - 3usize).slice::<BitDepth8>(N + 7), f)
            } else {
                // SAFETY: 8-bit pixels shifted by four fit in i16.
                unsafe { _mm_slli_epi16::<4>(input::<N>(&line.slice::<BitDepth8>(N))) }
            };
            rows[r & 7] = mid;
            if r < extra {
                continue;
            }
            let y = r - extra;
            let result = match (fv, compound) {
                (Some(f), true) => vertical::<N, 6>(&rows, y, f),
                (Some(f), false) => vertical::<N, 10>(&rows, y, f),
                (None, true) => mid,
                // SAFETY: horizontal result plus rounding fits in i16.
                (None, false) => unsafe {
                    _mm_srai_epi16::<4>(_mm_add_epi16(mid, _mm_set1_epi16(8)))
                },
            };
            match &mut output {
                Target::Compound(tmp) => {
                    let dst = &mut tmp[y * w + x..][..N];
                    // SAFETY: dst contains N i16 values, stores are unaligned.
                    unsafe {
                        if N == 8 {
                            _mm_storeu_si128(dst.as_mut_ptr().cast(), result)
                        } else {
                            _mm_storel_epi64(dst.as_mut_ptr().cast(), result)
                        }
                    }
                }
                Target::Picture(dst) => {
                    let line = *dst + x + y as isize * dst.pixel_stride::<BitDepth8>();
                    let dst = &mut *line.slice_mut::<BitDepth8>(N);
                    // SAFETY: destination guard covers exactly N bytes.
                    unsafe {
                        let px = _mm_packus_epi16(result, result);
                        if N == 8 {
                            _mm_storel_epi64(dst.as_mut_ptr().cast(), px)
                        } else {
                            dst.as_mut_ptr()
                                .cast::<i32>()
                                .write_unaligned(_mm_cvtsi128_si32(px))
                        }
                    }
                }
            }
        }
    }
}

// Expand sixteen 8-bit samples into the Q4 representation used by compound prediction.
pub(super) fn prepare(tmp: &mut [i16], src: Rav1dPictureDataComponentOffset, w: usize, h: usize) {
    for y in 0..h {
        let line = src + y as isize * src.pixel_stride::<BitDepth8>();
        let src = &*line.slice::<BitDepth8>(w);
        for (input, output) in src
            .chunks_exact(16)
            .zip(tmp[y * w..][..w].chunks_exact_mut(16))
        {
            // SAFETY: chunks contain 16 pixels each. SSE2 uses unaligned reads/writes.
            unsafe {
                let x = _mm_loadu_si128(input.as_ptr().cast());
                let zero = _mm_setzero_si128();
                _mm_storeu_si128(
                    output.as_mut_ptr().cast(),
                    _mm_slli_epi16::<4>(_mm_unpacklo_epi8(x, zero)),
                );
                _mm_storeu_si128(
                    output.as_mut_ptr().add(8).cast(),
                    _mm_slli_epi16::<4>(_mm_unpackhi_epi8(x, zero)),
                );
            }
        }
    }
}

pub(super) fn average(
    dst: Rav1dPictureDataComponentOffset,
    a: &[i16],
    b: &[i16],
    w: usize,
    h: usize,
) {
    for y in 0..h {
        let line = dst + y as isize * dst.pixel_stride::<BitDepth8>();
        let out = &mut *line.slice_mut::<BitDepth8>(w);
        let (a, b) = (&a[y * w..][..w], &b[y * w..][..w]);
        for (j, chunk) in out.chunks_exact_mut(16).enumerate() {
            // SAFETY: each input slice has w i16s and chunk covers 16 output
            // bytes. Saturation can only affect values clipped to 0 or 255.
            unsafe {
                let blend = |i: usize| {
                    let l = _mm_loadu_si128(a.as_ptr().add(i).cast());
                    let r = _mm_loadu_si128(b.as_ptr().add(i).cast());
                    _mm_srai_epi16::<5>(_mm_adds_epi16(_mm_adds_epi16(l, r), _mm_set1_epi16(16)))
                };
                let px = _mm_packus_epi16(blend(16 * j), blend(16 * j + 8));
                _mm_storeu_si128(chunk.as_mut_ptr().cast(), px);
            }
        }
    }
}
// 16 adjacent predictions per step. Each 128-bit half covers 8 outputs.
// Read exactly 23 source bytes (16+7), even at a page or tile boundary.
#[target_feature(enable = "avx2")]
unsafe fn wide(
    mut output: Target<'_>,
    src: Rav1dPictureDataComponentOffset,
    w: usize,
    h: usize,
    fh: Option<&[i8; 8]>,
    fv: Option<&[i8; 8]>,
) {
    let stride = src.pixel_stride::<BitDepth8>();
    let compound = matches!(output, Target::Compound(_));
    let extra = if fv.is_some() { 7 } else { 0 };
    let hf = fh.copied().unwrap_or_default();
    let vf = fv.copied().unwrap_or_default();
    let horizontal: [__m256i; 4] = std::array::from_fn(|k| {
        _mm256_set1_epi16(i16::from_le_bytes([hf[2 * k] as u8, hf[2 * k + 1] as u8]))
    });
    let vertical: [__m256i; 4] = std::array::from_fn(|k| {
        _mm256_set1_epi32(vf[2 * k] as u16 as i32 | ((vf[2 * k + 1] as i32) << 16))
    });
    let selectors: [__m256i; 4] = std::array::from_fn(|k| {
        let b = (2 * k) as i8;
        _mm256_broadcastsi128_si256(_mm_setr_epi8(
            b,
            b + 1,
            b + 1,
            b + 2,
            b + 2,
            b + 3,
            b + 3,
            b + 4,
            b + 4,
            b + 5,
            b + 5,
            b + 6,
            b + 6,
            b + 7,
            b + 7,
            b + 8,
        ))
    });
    for x in (0..w).step_by(16) {
        let mut rows = [_mm256_setzero_si256(); 8];
        for r in 0..h + extra {
            let line = src + x + (r as isize - if extra == 0 { 0 } else { 3 }) * stride;
            let mid = if fh.is_some() {
                let s = &*(line - 3usize).slice::<BitDepth8>(23);
                // SAFETY: unaligned loads of bytes 0..16 and 7..23. Shift
                // the second vector once so its lane starts at pixel 8.
                let pixels = unsafe {
                    let a = _mm_loadu_si128(s.as_ptr().cast());
                    let b = _mm_srli_si128::<1>(_mm_loadu_si128(s.as_ptr().add(7).cast()));
                    _mm256_inserti128_si256::<1>(_mm256_castsi128_si256(a), b)
                };
                // AV1 uses half-scale filter coefficients. Even a pair
                // of the largest positive taps fits without saturation.
                let dot = |k: usize| {
                    _mm256_maddubs_epi16(_mm256_shuffle_epi8(pixels, selectors[k]), horizontal[k])
                };
                let a = _mm256_add_epi16(dot(0), dot(1));
                let b = _mm256_add_epi16(dot(2), dot(3));
                _mm256_srai_epi16::<2>(_mm256_add_epi16(
                    _mm256_add_epi16(a, b),
                    _mm256_set1_epi16(2),
                ))
            } else {
                let s = &*line.slice::<BitDepth8>(16);
                // SAFETY: the guard covers exactly 16 input pixels.
                let v = unsafe { _mm_loadu_si128(s.as_ptr().cast()) };
                _mm256_slli_epi16::<4>(_mm256_cvtepu8_epi16(v))
            };
            rows[r & 7] = mid;
            if r < extra {
                continue;
            }
            let y = r - extra;
            let result = if fv.is_some() {
                let mut lo = _mm256_set1_epi32(if compound { 32 } else { 512 });
                let mut hi = lo;
                for k in 0..4 {
                    let a = rows[(y + k * 2) & 7];
                    let b = rows[(y + k * 2 + 1) & 7];
                    lo = _mm256_add_epi32(
                        lo,
                        _mm256_madd_epi16(_mm256_unpacklo_epi16(a, b), vertical[k]),
                    );
                    hi = _mm256_add_epi32(
                        hi,
                        _mm256_madd_epi16(_mm256_unpackhi_epi16(a, b), vertical[k]),
                    );
                }
                if compound {
                    _mm256_packs_epi32(_mm256_srai_epi32::<6>(lo), _mm256_srai_epi32::<6>(hi))
                } else {
                    _mm256_packs_epi32(_mm256_srai_epi32::<10>(lo), _mm256_srai_epi32::<10>(hi))
                }
            } else if compound {
                mid
            } else {
                _mm256_srai_epi16::<4>(_mm256_add_epi16(mid, _mm256_set1_epi16(8)))
            };
            match &mut output {
                Target::Compound(tmp) => {
                    let out = &mut tmp[y * w + x..][..16];
                    // SAFETY: 16 consecutive i16 values.
                    unsafe { _mm256_storeu_si256(out.as_mut_ptr().cast(), result) }
                }
                Target::Picture(dst) => {
                    let line = *dst + x + y as isize * dst.pixel_stride::<BitDepth8>();
                    let out = &mut *line.slice_mut::<BitDepth8>(16);
                    let result = _mm_packus_epi16(
                        _mm256_castsi256_si128(result),
                        _mm256_extracti128_si256::<1>(result),
                    );
                    // SAFETY: the guard covers the 16-byte store.
                    unsafe { _mm_storeu_si128(out.as_mut_ptr().cast(), result) }
                }
            }
        }
    }
}
