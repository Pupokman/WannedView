// AV1 deblocking, four independent 8-bit edge positions per SSE2 vector.
// Slice accesses are exactly the 4/6/8/14 source taps. No row padding,
// adjacent superblock or speculative wide read is required.
use crate::include::common::bitdepth::BitDepth8;
use crate::include::dav1d::picture::Rav1dPictureDataComponentOffset as Pos;
use std::arch::x86_64::*;
type V = __m128i;

// SAFETY: SSE2 is baseline on x86-64. All intrinsics act on registers;
// memory is accessed only through bounds-checked Rust slices.
#[inline(always)]
fn load<const ROWS: bool, const N: usize>(base: Pos, pitch: isize) -> [V; N] {
    unsafe {
        let z = _mm_setzero_si128();
        let mut p = [z; N];
        if ROWS {
            let mut i = 0;
            while i < N {
                let get = |r: isize| {
                    let a = base + r * pitch + i;
                    let bits = if N - i >= 4 {
                        i32::from_le_bytes((*a.slice::<BitDepth8>(4)).try_into().unwrap())
                    } else {
                        u16::from_le_bytes((*a.slice::<BitDepth8>(2)).try_into().unwrap()) as i32
                    };
                    _mm_cvtsi32_si128(bits)
                };
                let t = _mm_unpacklo_epi16(
                    _mm_unpacklo_epi8(get(0), get(1)),
                    _mm_unpacklo_epi8(get(2), get(3)),
                );
                p[i] = _mm_unpacklo_epi8(t, z);
                p[i + 1] = _mm_unpacklo_epi8(_mm_srli_si128::<4>(t), z);
                if N - i >= 4 {
                    p[i + 2] = _mm_unpackhi_epi8(t, z);
                    p[i + 3] = _mm_unpacklo_epi8(_mm_srli_si128::<12>(t), z);
                }
                i += 4;
            }
        } else {
            for (j, out) in p.iter_mut().enumerate() {
                let bytes = (base + j as isize * pitch).slice::<BitDepth8>(4);
                *out = _mm_unpacklo_epi8(
                    _mm_cvtsi32_si128(i32::from_le_bytes((*bytes).try_into().unwrap())),
                    z,
                );
            }
        }
        p
    }
}
#[inline(always)]
fn store<const ROWS: bool>(base: Pos, pitch: isize, p: &[V]) {
    unsafe {
        if ROWS {
            for (i, chunk) in p.chunks(4).enumerate() {
                let [a, b] = [chunk[0], chunk[1]];
                let ab = _mm_unpacklo_epi16(a, b);
                let cd = if chunk.len() == 4 {
                    _mm_unpacklo_epi16(chunk[2], chunk[3])
                } else {
                    ab
                };
                let data = _mm_packus_epi16(_mm_unpacklo_epi32(ab, cd), _mm_unpackhi_epi32(ab, cd));
                for (r, word) in std::mem::transmute::<V, [i32; 4]>(data)
                    .into_iter()
                    .enumerate()
                {
                    (base + r as isize * pitch + i * 4)
                        .slice_mut::<BitDepth8>(chunk.len())
                        .copy_from_slice(&word.to_le_bytes()[..chunk.len()]);
                }
            }
        } else {
            for (i, &v) in p.iter().enumerate() {
                let bytes = _mm_cvtsi128_si32(_mm_packus_epi16(v, v)).to_le_bytes();
                (base + i as isize * pitch)
                    .slice_mut::<BitDepth8>(4)
                    .copy_from_slice(&bytes);
            }
        }
    }
}
#[inline(always)]
fn kernel<const N: usize>(p: &mut [V; N], e: u8, i: u8, h: u8) -> usize {
    unsafe {
        let z = _mm_setzero_si128();
        let set = |a| _mm_set1_epi16(a);
        let add = |a, b| _mm_add_epi16(a, b);
        let sub = |a, b| _mm_sub_epi16(a, b);
        let or = |a, b| _mm_or_si128(a, b);
        let sel = |mask, x, y| or(_mm_and_si128(mask, x), _mm_andnot_si128(mask, y));
        let diff = |a, b| _mm_max_epi16(sub(a, b), sub(b, a));
        let gt = |a, b| _mm_cmpgt_epi16(a, b);
        let any = |v| _mm_movemask_epi8(v) & 255 != 0;
        let c = N / 2;
        let (l, r) = (p[c - 1], p[c]);
        let d = diff(l, r);
        let boundary = add(add(d, d), _mm_srli_epi16::<1>(diff(p[c - 2], p[c + 1])));
        let inner = _mm_max_epi16(diff(l, p[c - 2]), diff(r, p[c + 1]));
        let mut gradient = inner;
        let mut flat = inner;
        for j in 2..c.min(4) {
            gradient = _mm_max_epi16(
                gradient,
                _mm_max_epi16(diff(p[c - 1 - j], p[c - j]), diff(p[c + j], p[c + j - 1])),
            );
            flat = _mm_max_epi16(
                flat,
                _mm_max_epi16(diff(p[c - 1 - j], l), diff(p[c + j], r)),
            );
        }
        let reject = or(gt(gradient, set(i as i16)), gt(boundary, set(e as i16)));
        if !any(_mm_cmpeq_epi16(reject, z)) {
            return 0;
        }
        let orig = *p;
        let hev = gt(inner, set(h as i16));
        let clip = |a| _mm_min_epi16(set(127), _mm_max_epi16(set(-128), a));
        let delta = sub(r, l);
        let correction = _mm_and_si128(hev, clip(sub(p[c - 2], p[c + 1])));
        let f = _mm_andnot_si128(reject, clip(add(add(delta, add(delta, delta)), correction)));
        let f1 = _mm_srai_epi16::<3>(clip(add(f, set(4))));
        let f2 = _mm_srai_epi16::<3>(clip(add(f, set(3))));
        let outer = _mm_andnot_si128(hev, _mm_srai_epi16::<1>(add(f1, set(1))));
        p[c - 2] = add(p[c - 2], outer);
        p[c - 1] = add(l, f2);
        p[c] = sub(r, f1);
        p[c + 1] = sub(p[c + 1], outer);
        let mut radius = 2;
        if N >= 6 {
            let enable = _mm_cmpeq_epi16(or(reject, gt(flat, set(1))), z);
            if any(enable) {
                // Replicate endpoints. The wide filters are box sums with
                // one or three extra centre taps and integer rounding.
                let at = |k: isize| orig[k.clamp(0, N as isize - 1) as usize];
                let small = if N == 6 { 2 } else { 3 };
                for k in c - small..c + small {
                    let mut sum = add(set(4), orig[k]);
                    if N == 6 {
                        sum = add(sum, add(orig[k - 1], orig[k + 1]));
                    }
                    for j in -(small as isize)..=small as isize {
                        sum = add(
                            sum,
                            orig[(k as isize + j)
                                .clamp((c - small - 1) as isize, (c + small) as isize)
                                as usize],
                        );
                    }
                    p[k] = sel(enable, _mm_srli_epi16::<3>(sum), p[k]);
                }
                radius = small;
                if N == 14 {
                    for j in 4..7 {
                        flat = _mm_max_epi16(
                            flat,
                            _mm_max_epi16(diff(l, orig[c - 1 - j]), diff(r, orig[c + j])),
                        );
                    }
                    let wide = _mm_andnot_si128(gt(flat, set(1)), enable);
                    if any(wide) {
                        let mut sum = set(8);
                        for j in -5..=7 {
                            sum = add(sum, at(j));
                        }
                        for k in 1..13 {
                            let t = add(add(orig[k - 1], orig[k]), orig[k + 1]);
                            p[k] = sel(wide, _mm_srli_epi16::<4>(add(sum, t)), p[k]);
                            sum = add(sub(sum, at(k as isize - 6)), at(k as isize + 7));
                        }
                        radius = 6;
                    }
                }
            }
        }
        radius
    }
}
#[inline(never)]
fn edge<const ROWS: bool, const N: usize>(dst: Pos, pitch: isize, e: u8, i: u8, h: u8) {
    let step = if ROWS { 1 } else { pitch };
    let mut p = load::<ROWS, N>(dst - (N as isize / 2) * step, pitch);
    let radius = kernel(&mut p, e, i, h);
    if radius != 0 {
        store::<ROWS>(
            dst - radius as isize * step,
            pitch,
            &p[N / 2 - radius..N / 2 + radius],
        );
    }
}
#[inline(always)]
pub(super) fn filter<const ROWS: bool>(dst: Pos, pitch: isize, e: u8, i: u8, h: u8, wd: i32) {
    match wd {
        4 => edge::<ROWS, 4>(dst, pitch, e, i, h),
        6 => edge::<ROWS, 6>(dst, pitch, e, i, h),
        8 => edge::<ROWS, 8>(dst, pitch, e, i, h),
        16 => edge::<ROWS, 14>(dst, pitch, e, i, h),
        _ => unreachable!(),
    }
}
