// SPDX-License-Identifier: LGPL-2.1-or-later
// Rust implementation of FFmpeg 8.0.1 libswscale/yuv2rgb.c and
// x86/yuv_2_rgb.asm. Copyright (C) 2001-2007 Michael Niedermayer,
// (C) 2009-2010 Konstantin Shishkov. Same-size BT.601 limited only.
//
// Each 2x2 square shares U and V. Reuse the chroma contributions for
// two luma rows and write RGBA directly to the caller's image buffer.
pub fn supported(w: usize, h: usize) -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        w >= 16
            && w <= 32768
            && h >= 2
            && h <= 32768
            && w % 16 == 0
            && h % 2 == 0
            && is_x86_feature_detected!("avx2")
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = (w, h);
        false
    }
}

/// Safety: each pointer must reference a live plane of a YUV420P frame
/// with the stated stride and dimensions, disjoint from dst. Row padding
/// can be uninitialized. The converter reads only the active pixels.
pub unsafe fn rgba(
    w: usize,
    h: usize,
    planes: [*const u8; 3],
    stride: [usize; 3],
    dst: &mut [u8],
) -> bool {
    if !supported(w, h) || dst.len() < w * h * 4 {
        return false;
    }
    for i in 0..3 {
        let shift = usize::from(i > 0);
        let width = w >> shift;
        if stride[i] < width || stride[i] > i32::MAX as usize || planes[i].is_null() {
            return false;
        }
    }
    #[cfg(target_arch = "x86_64")]
    // Each pair of rows contains an integral number of 16-pixel blocks,
    // and the bounds above cover the last read in every plane.
    unsafe {
        // Non-temporal stores reduce cache displacement on large frames.
        // w is a multiple of 16 so every block has the same alignment.
        if w * h >= 4 * 1024 * 1024 && dst.as_ptr().align_offset(16) == 0 {
            if dst.as_ptr().align_offset(32) == 0 {
                avx::<32>(w, h, planes, stride, dst)
            } else {
                avx::<16>(w, h, planes, stride, dst)
            }
            std::arch::x86_64::_mm_sfence();
        } else {
            avx::<0>(w, h, planes, stride, dst);
        }
    }
    true
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn avx<const STREAM: usize>(
    w: usize,
    h: usize,
    planes: [*const u8; 3],
    stride: [usize; 3],
    dst: &mut [u8],
) {
    use std::arch::x86_64::*;
    let mask = _mm256_broadcastsi128_si256(_mm_setr_epi8(
        0, 8, 1, 9, 2, 10, 3, 11, 4, 12, 5, 13, 6, 14, 7, 15,
    ));
    let [sy, su, sv] = stride;
    let [yp, up, vp] = planes;
    for row in 0..h / 2 {
        let y = yp.add(2 * row * sy);
        let u = up.add(row * su);
        let v = vp.add(row * sv);
        let out = dst.as_mut_ptr().add(8 * row * w);
        for x in (0..w).step_by(16) {
            let chroma = |p: *const u8| {
                let half = _mm_loadl_epi64(p.add(x / 2).cast());
                let samples = _mm256_cvtepu8_epi16(_mm_unpacklo_epi8(half, half));
                _mm256_slli_epi16::<3>(_mm256_sub_epi16(samples, _mm256_set1_epi16(128)))
            };
            let (u, v) = (chroma(u), chroma(v));
            // Multiply-high truncates each signed term before addition.
            let red = _mm256_mulhi_epi16(v, _mm256_set1_epi16(13075));
            let green = _mm256_add_epi16(
                _mm256_mulhi_epi16(u, _mm256_set1_epi16(-3209)),
                _mm256_mulhi_epi16(v, _mm256_set1_epi16(-6660)),
            );
            let blue = _mm256_mulhi_epi16(u, _mm256_set1_epi16(16525));
            for line in 0..2 {
                let l = _mm256_cvtepu8_epi16(_mm_loadu_si128(y.add(line * sy + x).cast()));
                let yy = _mm256_mulhi_epi16(
                    _mm256_slli_epi16::<3>(_mm256_sub_epi16(l, _mm256_set1_epi16(16))),
                    _mm256_set1_epi16(9539),
                );
                let rg = _mm256_shuffle_epi8(
                    _mm256_packus_epi16(_mm256_add_epi16(yy, red), _mm256_add_epi16(yy, green)),
                    mask,
                );
                let ba = _mm256_shuffle_epi8(
                    _mm256_packus_epi16(_mm256_add_epi16(yy, blue), _mm256_set1_epi16(255)),
                    mask,
                );
                let lo = _mm256_unpacklo_epi16(rg, ba);
                let hi = _mm256_unpackhi_epi16(rg, ba);
                let d = out.add((line * w + x) * 4);
                if STREAM == 16 {
                    _mm_stream_si128(d.cast(), _mm256_castsi256_si128(lo));
                    _mm_stream_si128(d.add(16).cast(), _mm256_castsi256_si128(hi));
                    _mm_stream_si128(d.add(32).cast(), _mm256_extracti128_si256::<1>(lo));
                    _mm_stream_si128(d.add(48).cast(), _mm256_extracti128_si256::<1>(hi));
                } else {
                    let a = _mm256_permute2x128_si256::<0x20>(lo, hi);
                    let b = _mm256_permute2x128_si256::<0x31>(lo, hi);
                    if STREAM == 32 {
                        _mm256_stream_si256(d.cast(), a);
                        _mm256_stream_si256(d.add(32).cast(), b);
                    } else {
                        _mm256_storeu_si256(d.cast(), a);
                        _mm256_storeu_si256(d.add(32).cast(), b);
                    }
                }
            }
        }
    }
}

#[test]
fn reject_unsupported_shapes_and_strides() {
    let src = [128u8; 32];
    let planes = [src.as_ptr(); 3];
    let mut dst = [66; 128];
    unsafe {
        assert!(!rgba(14, 2, planes, [16, 8, 8], &mut dst));
        assert!(!rgba(16, 1, planes, [16, 8, 8], &mut dst));
        assert!(!rgba(16, 2, planes, [16, 7, 8], &mut dst));
        assert!(!rgba(16, 2, planes, [16, 8, 8], &mut dst[..127]));
        assert!(!rgba(16, 2, [std::ptr::null(); 3], [16, 8, 8], &mut dst));
    }
    assert_eq!(dst, [66; 128]);
}
#[test]
fn pitched_planes_opaque_alpha_and_unaligned_output() {
    if !supported(16, 2) {
        return;
    }
    let mut y = [0u8; 33];
    y[..16].fill(16);
    y[17..].fill(235);
    let uv = [128u8; 8];
    let mut dst = [66; 130];
    unsafe {
        assert!(rgba(
            16,
            2,
            [y.as_ptr(), uv.as_ptr(), uv.as_ptr()],
            [17, 8, 8],
            &mut dst[1..129]
        ));
    }
    assert_eq!((dst[0], dst[129]), (66, 66));
    assert!(dst[1..65].chunks_exact(4).all(|p| p == [0, 0, 0, 255]));
    let white = ((219 * 9539) >> 13) as u8;
    assert!(dst[65..129]
        .chunks_exact(4)
        .all(|p| p == [white, white, white, 255]));
}

pub fn motion(w: usize, h: usize, y: &[u8], u: &[u8], v: &[u8], out: &mut [u8]) {
    assert!(
        w % 2 == 0
            && h % 2 == 0
            && y.len() == w * h
            && u.len() == w * h / 4
            && v.len() == w * h / 4
            && out.len() == w * h * 4
    );
    if unsafe {
        rgba(
            w,
            h,
            [y.as_ptr(), u.as_ptr(), v.as_ptr()],
            [w, w / 2, w / 2],
            out,
        )
    } {
        return;
    }
    scalar(w, y, u, v, out);
}
pub(crate) fn scalar(w: usize, y: &[u8], u: &[u8], v: &[u8], out: &mut [u8]) {
    for (i, p) in out.chunks_exact_mut(4).enumerate() {
        let k = (i / w / 2) * (w / 2) + i % w / 2;
        let (u, v) = (u[k] as i32 - 128, v[k] as i32 - 128);
        let l = ((y[i] as i32 - 16) * 9539) >> 13;
        let clip = |n: i32| n.clamp(0, 255) as u8;
        p.copy_from_slice(&[
            clip(l + ((v * 13075) >> 13)),
            clip(l + ((u * (-3209)) >> 13) + ((v * (-6660)) >> 13)),
            clip(l + ((u * 16525) >> 13)),
            255,
        ]);
    }
}
#[test]
fn compare_motion_kernels() {
    for w in [16, 32, 320, 322] {
        let y: Vec<_> = (0..w * 32).map(|i| (i * 7) as u8).collect();
        let u: Vec<_> = (0..w * 8).map(|i| (i * 3) as u8).collect();
        let v: Vec<_> = (0..w * 8).map(|i| (i * 17) as u8).collect();
        let mut a = vec![0; y.len() * 4];
        let mut b = a.clone();
        motion(w, 32, &y, &u, &v, &mut a);
        scalar(w, &y, &u, &v, &mut b);
        assert_eq!(a, b);
    }
}
