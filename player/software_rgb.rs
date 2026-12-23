// Direct output to a locked SDL software texture. The Q6 factors and
// truncation match the limited-range BT.601 conversion used by SDL2.
// Saturating addition also handles out-of-range Y and Cb without wrap.
use std::arch::x86_64::*;

/// Caller has checked AVX2 support. dst must be writable for h rows
/// of 4*w bytes at the given pitch and disjoint from the input planes.
#[target_feature(enable = "avx2")]
pub(super) unsafe fn convert(
    y: &[u8],
    u: &[u8],
    v: &[u8],
    w: usize,
    h: usize,
    dst: *mut u8,
    pitch: usize,
) {
    assert!(w > 0 && w <= 8192 && w >= 32 && w % 2 == 0 && h > 0 && h <= 8192 && h % 2 == 0);
    assert!(y.len() == w * h && u.len() == w * h / 4 && v.len() == u.len());
    assert!(pitch >= 4 * w && pitch <= isize::MAX as usize / h);
    let zero = _mm256_setzero_si256();
    let bias = _mm256_set1_epi16(128);
    let white = _mm256_set1_epi8(-1);
    for row in (0..h).step_by(2) {
        for start in (0..w).step_by(32) {
            // Align the last vector with the right edge. An overlap writes
            // exactly the same pixels. Even width preserves chroma alignment.
            let x = start.min(w - 32);
            let k = row / 2 * (w / 2) + x / 2;
            let chroma = |src: &[u8]| {
                _mm256_sub_epi16(
                    _mm256_cvtepu8_epi16(_mm_loadu_si128(src.as_ptr().add(k).cast())),
                    bias,
                )
            };
            let cb = chroma(u);
            let cr = chroma(v);
            let mul = |a, n| _mm256_mullo_epi16(a, _mm256_set1_epi16(n));
            let b = mul(cb, 129);
            let r = mul(cr, 102);
            let g = _mm256_add_epi16(mul(cb, -25), mul(cr, -52));
            for j in [row, row + 1] {
                let l = _mm256_loadu_si256(y.as_ptr().add(j * w + x).cast());
                let y16 = |a| mul(_mm256_sub_epi16(a, _mm256_set1_epi16(16)), 75);
                let lo = y16(_mm256_unpacklo_epi8(l, zero));
                let hi = y16(_mm256_unpackhi_epi8(l, zero));
                let channel = |c| {
                    _mm256_packus_epi16(
                        _mm256_srai_epi16::<6>(_mm256_adds_epi16(lo, _mm256_unpacklo_epi16(c, c))),
                        _mm256_srai_epi16::<6>(_mm256_adds_epi16(hi, _mm256_unpackhi_epi16(c, c))),
                    )
                };
                let (b, g, r) = (channel(b), channel(g), channel(r));
                let bg0 = _mm256_unpacklo_epi8(b, g);
                let bg1 = _mm256_unpackhi_epi8(b, g);
                let ra0 = _mm256_unpacklo_epi8(r, white);
                let ra1 = _mm256_unpackhi_epi8(r, white);
                let a = _mm256_unpacklo_epi16(bg0, ra0);
                let b = _mm256_unpackhi_epi16(bg0, ra0);
                let c = _mm256_unpacklo_epi16(bg1, ra1);
                let d = _mm256_unpackhi_epi16(bg1, ra1);
                let target = dst.add(j * pitch + x * 4);
                _mm256_storeu_si256(target.cast(), _mm256_permute2x128_si256::<0x20>(a, b));
                _mm256_storeu_si256(
                    target.add(32).cast(),
                    _mm256_permute2x128_si256::<0x20>(c, d),
                );
                _mm256_storeu_si256(
                    target.add(64).cast(),
                    _mm256_permute2x128_si256::<0x31>(a, b),
                );
                _mm256_storeu_si256(
                    target.add(96).cast(),
                    _mm256_permute2x128_si256::<0x31>(c, d),
                );
            }
        }
    }
}

#[test]
fn padded_rows_and_all_color_triples() {
    if !is_x86_feature_detected!("avx2") {
        return;
    }
    let (w, h) = (512, 256);
    let pitch = w * 4 + 13;
    let u: Vec<_> = (0..w * h / 4).map(|i| i as u8).collect();
    let v: Vec<_> = (0..w * h / 4).map(|i| (i >> 8) as u8).collect();
    let mut out = vec![0x5a; pitch * h + 1];
    for half in [0, 128] {
        let v: Vec<_> = v.iter().map(|x| x + half).collect();
        for base in (0..256).step_by(4) {
            let y: Vec<_> = (0..w * h)
                .map(|i| ((i % 2) + 2 * (i / w % 2) + base) as u8)
                .collect();
            unsafe { convert(&y, &u, &v, w, h, out.as_mut_ptr().add(1), pitch) };
            assert_eq!(out[0], 0x5a);
            for (j, line) in out[1..].chunks_exact(pitch).enumerate() {
                assert!(line[4 * w..].iter().all(|&x| x == 0x5a));
                for x in 0..w {
                    let k = j / 2 * (w / 2) + x / 2;
                    let (l, cb, cr) = (
                        (y[j * w + x] as i32 - 16) * 75,
                        u[k] as i32 - 128,
                        v[k] as i32 - 128,
                    );
                    let c = |n: i32| ((l + n) >> 6).clamp(0, 255) as u8;
                    assert_eq!(
                        line[x * 4..x * 4 + 4],
                        [c(129 * cb), c(-25 * cb - 52 * cr), c(102 * cr), 255]
                    );
                }
            }
        }
    }
}

#[test]
fn even_width_tail_and_padded_pitch() {
    if !is_x86_feature_detected!("avx2") {
        return;
    }
    for w in [32usize, 34, 46, 62, 64, 66, 300, 366, 1918] {
        let h = 6;
        let pitch = 4 * w + 19;
        let y: Vec<_> = (0..w * h).map(|i| (i * 31 + 165) as u8).collect();
        let u: Vec<_> = (0..w * h / 4).map(|i| (i * 13) as u8).collect();
        let v: Vec<_> = (0..w * h / 4).map(|i| (i * 23 + 71) as u8).collect();
        let mut out = vec![0xbd; pitch * h];
        unsafe {
            convert(&y, &u, &v, w, h, out.as_mut_ptr(), pitch);
        }
        for row in 0..h {
            let line = &out[row * pitch..][..pitch];
            assert!(line[w * 4..].iter().all(|&x| x == 0xbd));
            for x in 0..w {
                let i = row / 2 * (w / 2) + x / 2;
                let l = (y[row * w + x] as i32 - 16) * 75;
                let cb = u[i] as i32 - 128;
                let cr = v[i] as i32 - 128;
                let c = |n: i32| ((n + l) >> 6).clamp(0, 255) as u8;
                assert_eq!(
                    line[x * 4..x * 4 + 4],
                    [c(cb * 129), c(-25 * cb - 52 * cr), c(102 * cr), 255]
                );
            }
        }
    }
}
