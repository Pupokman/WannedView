//! Scratch space for SDL's 8-bit video path. A texture upload consumes its
//! input synchronously. Keep the output borrowed only for that call.
use std::cell::RefCell;

thread_local! {
    static NV12: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static PLANAR: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

// P010 needs the high byte only. A renderer without NV12 needs both
// channels of the interleaved UV plane, in the same order as the input.
fn split(src: &[u8], high: &mut [u8], mut low: Option<&mut [u8]>) {
    let n = src.len() / 2;
    assert_eq!(high.len(), n);
    assert!(low.as_ref().is_none_or(|bytes| bytes.len() == n));
    let mut i = 0;
    #[cfg(target_arch = "x86_64")]
    while n - i >= 16 {
        use std::arch::x86_64::*;
        // SSE2 is baseline on x64. Each iteration reads 32 bytes and
        // writes 16 to each disjoint plane. Neither pointer needs alignment.
        unsafe {
            let p = src.as_ptr().add(i * 2);
            let a = _mm_loadu_si128(p.cast());
            let b = _mm_loadu_si128(p.add(16).cast());
            let hi = _mm_packus_epi16(_mm_srli_epi16::<8>(a), _mm_srli_epi16::<8>(b));
            _mm_storeu_si128(high.as_mut_ptr().add(i).cast(), hi);
            if let Some(lo) = &mut low {
                let mask = _mm_set1_epi16(255);
                let bytes = _mm_packus_epi16(_mm_and_si128(a, mask), _mm_and_si128(b, mask));
                _mm_storeu_si128(lo.as_mut_ptr().add(i).cast(), bytes);
            }
        }
        i += 16;
    }
    while i < n {
        high[i] = src[2 * i + 1];
        if let Some(lo) = &mut low {
            lo[i] = src[2 * i];
        }
        i += 1;
    }
}

pub(super) fn p010<R>(src: &[u8], upload: impl FnOnce(&[u8]) -> R) -> R {
    NV12.with_borrow_mut(|dst| {
        dst.resize(src.len() / 2, 0);
        // P010 is little-endian, left-aligned. The high byte is exactly
        // the previous 8-bit truncation for both luma and interleaved UV.
        split(src, dst, None);
        upload(dst)
    })
}

pub(super) fn planar<R>(uv: &[u8], upload: impl FnOnce(&[u8], &[u8]) -> R) -> R {
    PLANAR.with_borrow_mut(|dst| {
        let n = uv.len() / 2;
        dst.resize(2 * n, 0);
        let (u, v) = dst.split_at_mut(n);
        split(uv, v, Some(u));
        upload(u, v)
    })
}

pub(super) fn release() {
    NV12.set(Vec::new());
    PLANAR.set(Vec::new());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn p010_high_byte_and_chroma_order() {
        let mut src = vec![0xff];
        for sample in 0..1024u16 {
            src.extend_from_slice(&(sample << 6).to_le_bytes());
        }
        p010(&src[1..], |packed| {
            assert_eq!(packed.len(), 1024);
            for (i, &pixel) in packed.iter().enumerate() {
                assert_eq!(pixel, (i >> 2) as u8);
            }
        });
        let frame = [0, 16, 64, 40, 128, 170, 192, 235, 128, 31, 64, 201];
        p010(&frame, |packed| {
            assert_eq!(packed, &[16, 40, 170, 235, 31, 201]);
            planar(&packed[4..], |u, v| {
                assert_eq!(u, &[31]);
                assert_eq!(v, &[201]);
            });
        });
    }

    #[test]
    fn reuse_across_sizes() {
        let src: Vec<_> = (0..4097).map(|i| (i * 17 + 31) as u8).collect();
        let first = p010(&src, |packed| packed.as_ptr());
        for n in [0, 1, 2, 14, 32, 66, 511, 1024, 4097] {
            p010(&src[..n], |packed| {
                assert_eq!(packed.as_ptr(), first);
                assert_eq!(packed.len(), n / 2);
                assert!(packed
                    .iter()
                    .copied()
                    .eq(src[..n].chunks_exact(2).map(|p| p[1])));
            });
            planar(&src[..n], |u, v| {
                assert!(u.iter().copied().eq(src[..n].chunks_exact(2).map(|p| p[0])));
                assert!(v.iter().copied().eq(src[..n].chunks_exact(2).map(|p| p[1])));
            });
        }
        release();
        assert_eq!(NV12.with_borrow(Vec::capacity), 0);
        assert_eq!(PLANAR.with_borrow(Vec::capacity), 0);
    }
}
