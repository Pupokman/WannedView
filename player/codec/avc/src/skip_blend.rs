// x86_64 guarantees SSE2. N=16 luma and N=8 chroma use exactly one
// unaligned load per source row, including at the bottom-right edge.
use core::arch::x86_64::*;
#[inline]
pub(crate) fn blend<const N: usize>(
    dst: &mut [u8],
    a: &[u8],
    b: &[u8],
    w: u16,
    start: usize,
    stride: usize,
) {
    assert!((N == 8 || N == 16) && stride >= N && w <= 64);
    let end = stride
        .checked_mul(N - 1)
        .and_then(|n| n.checked_add(N))
        .unwrap();
    let dst = &mut dst[start..][..end];
    let a = &a[start..][..end];
    let b = &b[start..][..end];
    // SAFETY: all three slices include the last N-byte row. Weighted
    // products plus rounding are in [0, 16352], within signed 16-bit.
    unsafe {
        let wa = _mm_set1_epi16(w as i16);
        let wb = _mm_set1_epi16(64 - w as i16);
        let zero = _mm_setzero_si128();
        let mix = |p, q| {
            _mm_srli_epi16::<6>(_mm_add_epi16(
                _mm_set1_epi16(32),
                _mm_add_epi16(_mm_mullo_epi16(p, wa), _mm_mullo_epi16(q, wb)),
            ))
        };
        for row in 0..N {
            let pos = row * stride;
            let load = |s: &[u8]| {
                let ptr = s.as_ptr().add(pos).cast();
                if N == 16 {
                    _mm_loadu_si128(ptr)
                } else {
                    _mm_loadl_epi64(ptr)
                }
            };
            let (l, r) = (load(a), load(b));
            let out = if w == 32 {
                _mm_avg_epu8(l, r)
            } else {
                let low = mix(_mm_unpacklo_epi8(l, zero), _mm_unpacklo_epi8(r, zero));
                let high = if N == 16 {
                    mix(_mm_unpackhi_epi8(l, zero), _mm_unpackhi_epi8(r, zero))
                } else {
                    zero
                };
                _mm_packus_epi16(low, high)
            };
            let d = dst.as_mut_ptr().add(pos).cast();
            if N == 16 {
                _mm_storeu_si128(d, out)
            } else {
                _mm_storel_epi64(d, out)
            }
        }
    }
}
#[cfg(test)]
#[test]
fn exhaustive_blend() {
    fn check<const N: usize>() {
        let stride = N + 5;
        let size = 3 + stride * (N - 1) + N;
        let (mut a, mut b) = (vec![0; size], vec![0; size]);
        for base in (0..65536).step_by(N * N) {
            for i in 0..N * N {
                let p = 3 + i / N * stride + i % N;
                a[p] = ((base + i) >> 8) as u8;
                b[p] = (base + i) as u8;
            }
            for w in 0..=64 {
                let mut dst = vec![133; size];
                blend::<N>(&mut dst, &a, &b, w, 3, stride);
                for p in 0..size {
                    let expected = if p < 3 || (p - 3) % stride >= N {
                        133
                    } else {
                        ((a[p] as u16 * w + b[p] as u16 * (64 - w) + 32) >> 6) as u8
                    };
                    assert_eq!(dst[p], expected);
                }
            }
        }
    }
    check::<8>();
    check::<16>();
}
