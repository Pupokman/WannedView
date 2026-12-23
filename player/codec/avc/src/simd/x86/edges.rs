// H.264 8-bit deblocking. Keep the reference kernel for edges with
// strong filtering or CPUs without AVX2.
use super::{level, scalar, SimdLevel};
use core::arch::x86_64::*;

type Lines = [[u8; 16]; 8];

// Each of eight vectors holds an eight-byte row in its low half.
// The same transpose converts columns back into rows.
#[inline(always)]
unsafe fn transpose(a: [__m128i; 8]) -> [__m128i; 8] {
    let p = _mm_unpacklo_epi8(a[0], a[1]);
    let q = _mm_unpacklo_epi8(a[2], a[3]);
    let r = _mm_unpacklo_epi8(a[4], a[5]);
    let s = _mm_unpacklo_epi8(a[6], a[7]);
    let (u, v) = (_mm_unpacklo_epi16(p, q), _mm_unpackhi_epi16(p, q));
    let (w, x) = (_mm_unpacklo_epi16(r, s), _mm_unpackhi_epi16(r, s));
    let c0 = _mm_unpacklo_epi32(u, w);
    let c2 = _mm_unpackhi_epi32(u, w);
    let c4 = _mm_unpacklo_epi32(v, x);
    let c6 = _mm_unpackhi_epi32(v, x);
    [
        c0,
        _mm_srli_si128::<8>(c0),
        c2,
        _mm_srli_si128::<8>(c2),
        c4,
        _mm_srli_si128::<8>(c4),
        c6,
        _mm_srli_si128::<8>(c6),
    ]
}

#[inline]
fn span(stride: usize) -> usize {
    stride
        .checked_mul(15)
        .and_then(|v| v.checked_add(8))
        .expect("invalid edge stride")
}
// Each 4-byte group is p1,p0,q0,q1. SSE2 is baseline on x86-64.
// Interleave Cb and Cr before the transpose to read each row once.
#[inline]
pub(crate) fn load_uv(s: &mut Lines, u: &[u8], v: &[u8], stride: usize) {
    let size = stride
        .checked_mul(7)
        .and_then(|n| n.checked_add(4))
        .unwrap();
    assert!(size <= u.len() && size <= v.len());
    // SAFETY: size covers the last 4-byte input and each destination
    // is a full 16-byte row. All memory operations allow unaligned data.
    unsafe {
        let t = transpose(core::array::from_fn(|i| {
            _mm_unpacklo_epi32(
                _mm_loadu_si32(u.as_ptr().add(i * stride).cast()),
                _mm_loadu_si32(v.as_ptr().add(i * stride).cast()),
            )
        }));
        for k in 0..4 {
            _mm_storeu_si128(
                s[k + 2].as_mut_ptr().cast(),
                _mm_unpacklo_epi64(t[k], t[k + 4]),
            );
        }
    }
}
pub fn load_edge_lines_v(plane: &[u8], base: usize, stride: usize) -> Lines {
    let p = &plane[base..][..span(stride)];
    let mut dst = [[0; 16]; 8];
    // SAFETY: span covers all 16 rows of eight bytes. SSE2 is baseline on x86-64.
    unsafe {
        for part in [0, 8] {
            let t = transpose(core::array::from_fn(|i| {
                _mm_loadl_epi64(p.as_ptr().add((part + i) * stride).cast())
            }));
            for i in 0..8 {
                _mm_storel_epi64(dst[i].as_mut_ptr().add(part).cast(), t[i]);
            }
        }
    }
    dst
}
pub fn store_edge_lines_v(plane: &mut [u8], base: usize, stride: usize, s: &Lines) {
    let p = &mut plane[base..][..span(stride)];
    // SAFETY: source halves contain eight bytes, output span as above.
    unsafe {
        for part in [0, 8] {
            let t = transpose(core::array::from_fn(|i| {
                _mm_loadl_epi64(s[i].as_ptr().add(part).cast())
            }));
            for (i, row) in t.into_iter().enumerate() {
                _mm_storel_epi64(p.as_mut_ptr().add((part + i) * stride).cast(), row);
            }
        }
    }
}

pub fn deblock_luma_lines(s: &mut Lines, bs: &[i8; 16], tc0: &[i8; 16], a: i32, b: i32) {
    filter::<true>(s, bs, tc0, a, b)
}
pub fn deblock_chroma_lines(s: &mut Lines, bs: &[i8; 16], tc0: &[i8; 16], a: i32, b: i32) {
    filter::<false>(s, bs, tc0, a, b)
}
#[inline]
fn filter<const LUMA: bool>(s: &mut Lines, bs: &[i8; 16], tc0: &[i8; 16], a: i32, b: i32) {
    if a <= 0 || b <= 0 {
        return;
    }
    if level() >= SimdLevel::Avx2 && !bs.contains(&4) {
        // SAFETY: feature check above. Each vector reads a complete 16-byte
        // row. All intermediates, including the signed delta, fit i16.
        unsafe { normal::<LUMA>(s, bs, tc0, a.min(256) as i16, b.min(256) as i16) }
    } else if LUMA {
        scalar::deblock_luma_lines(s, bs, tc0, a, b)
    } else {
        scalar::deblock_chroma_lines(s, bs, tc0, a, b)
    }
}

#[target_feature(enable = "avx2")]
unsafe fn normal<const LUMA: bool>(
    s: &mut Lines,
    bs: &[i8; 16],
    tc0: &[i8; 16],
    alpha: i16,
    beta: i16,
) {
    let load = |r: &[u8; 16]| _mm256_cvtepu8_epi16(_mm_loadu_si128(r.as_ptr().cast()));
    let save = |r: &mut [u8; 16], x: __m256i| {
        let bytes = _mm_packus_epi16(_mm256_castsi256_si128(x), _mm256_extracti128_si256::<1>(x));
        _mm_storeu_si128(r.as_mut_ptr().cast(), bytes);
    };
    let add = _mm256_add_epi16;
    let sub = _mm256_sub_epi16;
    let and = _mm256_and_si256;
    let zero = _mm256_setzero_si256();
    let one = _mm256_set1_epi16(1);
    let near = |x, y, t| _mm256_cmpgt_epi16(_mm256_set1_epi16(t), _mm256_abs_epi16(sub(x, y)));
    let clip = |x, t| _mm256_max_epi16(sub(zero, t), _mm256_min_epi16(x, t));
    let (p1, p, q, q1) = (load(&s[2]), load(&s[3]), load(&s[4]), load(&s[5]));
    let strength = _mm256_cvtepi8_epi16(_mm_loadu_si128(bs.as_ptr().cast()));
    let enabled = and(
        and(_mm256_cmpgt_epi16(strength, zero), near(p, q, alpha)),
        and(near(p1, p, beta), near(q1, q, beta)),
    );
    if _mm256_testz_si256(enabled, enabled) != 0 {
        return;
    }
    let t = _mm256_cvtepi8_epi16(_mm_loadu_si128(tc0.as_ptr().cast()));
    let cap = if LUMA {
        let (p2, q2) = (load(&s[1]), load(&s[6]));
        let (ap, aq) = (near(p2, p, beta), near(q2, q, beta));
        let avg = _mm256_avg_epu16(p, q);
        let adjust = |x, y, m| {
            let d = sub(_mm256_srli_epi16::<1>(add(y, avg)), x);
            add(x, and(and(enabled, m), clip(d, t)))
        };
        save(&mut s[2], adjust(p1, p2, ap));
        save(&mut s[5], adjust(q1, q2, aq));
        sub(sub(t, ap), aq)
    } else {
        add(t, one)
    };
    let raw = add(
        _mm256_slli_epi16::<2>(sub(q, p)),
        add(sub(p1, q1), _mm256_set1_epi16(4)),
    );
    let delta = and(enabled, clip(_mm256_srai_epi16::<3>(raw), cap));
    save(&mut s[3], add(p, delta));
    save(&mut s[4], sub(q, delta));
}

#[cfg(test)]
#[test]
fn edges_and_weights_match_reference() {
    let mut seed = 123u32;
    let mut byte = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as u8
    };
    for j in 0..12000 {
        let center = byte();
        let sample: Lines = core::array::from_fn(|_| {
            core::array::from_fn(|_| {
                if j % 3 == 0 {
                    byte()
                } else {
                    center.wrapping_add(byte() % 19)
                }
            })
        });
        let bs = core::array::from_fn(|_| (byte() % 4) as i8);
        let tc = core::array::from_fn(|_| (byte() % 26) as i8);
        let (a, b) = (byte() as i32, (byte() % 19) as i32);
        for luma in [true, false] {
            let (mut actual, mut expected) = (sample, sample);
            if luma {
                deblock_luma_lines(&mut actual, &bs, &tc, a, b);
                scalar::deblock_luma_lines(&mut expected, &bs, &tc, a, b);
            } else {
                deblock_chroma_lines(&mut actual, &bs, &tc, a, b);
                scalar::deblock_chroma_lines(&mut expected, &bs, &tc, a, b);
            }
            assert_eq!(actual, expected);
        }
    }
    for n in 0..=256 {
        let a: [u8; 256] = core::array::from_fn(|_| byte());
        let b: [u8; 256] = core::array::from_fn(|_| byte());
        for w in -4..=68 {
            let (mut actual, mut expected) = ([71; 256], [71; 256]);
            super::weighted_bi_implicit(&a[..n], &b, &mut actual, w, 64 - w);
            scalar::weighted_bi_implicit(&a[..n], &b, &mut expected, w, 64 - w);
            assert_eq!(actual, expected);
        }
    }
}
