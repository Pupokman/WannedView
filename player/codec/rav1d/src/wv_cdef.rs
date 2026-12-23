// Wanned View: 8-bit AV1 constrained directional enhancement, SSE2 in Rust.
use super::*;
use crate::include::common::bitdepth::BitDepth8;
use std::arch::x86_64::*;

#[inline]
fn constrain_lanes(diff: __m128i, threshold: i32, shift: i32) -> __m128i {
    // SAFETY: x86-64 has SSE2. The only off-image value is -32768.
    // Its unsigned magnitude after subtraction always exceeds the threshold
    // even after the damping shift, so its contribution is zero.
    unsafe {
        let sign = _mm_srai_epi16::<15>(diff);
        let magnitude = _mm_sub_epi16(_mm_xor_si128(diff, sign), sign);
        let limit = _mm_subs_epu16(
            _mm_set1_epi16(threshold as i16),
            _mm_srl_epi16(magnitude, _mm_cvtsi32_si128(shift)),
        );
        let value = _mm_sub_epi16(limit, _mm_subs_epu16(limit, magnitude));
        _mm_sub_epi16(_mm_xor_si128(value, sign), sign)
    }
}

#[inline]
fn load<const W: usize>(row: &[i16]) -> __m128i {
    assert!(row.len() >= W && (W == 4 || W == 8));
    // SAFETY: read exactly W samples without an alignment requirement.
    unsafe {
        if W == 8 {
            _mm_loadu_si128(row.as_ptr().cast())
        } else {
            _mm_loadl_epi64(row.as_ptr().cast())
        }
    }
}

pub(super) fn filter<const W: usize>(
    dst: Rav1dPictureDataComponentOffset,
    tmp: &[i16],
    h: usize,
    pri: i32,
    sec: i32,
    dir: usize,
    damping: i32,
) {
    let ps = (damping - pri.max(1).ilog2() as i32).max(0);
    let ss = (damping - sec.max(1).ilog2() as i32).max(0);
    for y in 0..h {
        let off = (y + 2) * TMP_STRIDE + 2;
        let px = load::<W>(&tmp[off..]);
        let mut low = px;
        let mut high = px;
        // SAFETY: x86-64 supports SSE2. Inputs are 8 bit or the signed
        // sentinel. All offsets are checked by slice indexing and load().
        unsafe {
            let mut sum = _mm_setzero_si128();
            for k in 0..2 {
                let mut pair = |direction: usize, strength, shift| {
                    let delta = dav1d_cdef_directions[direction][k] as isize;
                    let a = load::<W>(&tmp[off.wrapping_add_signed(delta)..]);
                    let b = load::<W>(&tmp[off.wrapping_add_signed(-delta)..]);
                    if pri != 0 && sec != 0 {
                        // Unsigned min and signed max ignore unavailable neighbours.
                        low = _mm_sub_epi16(low, _mm_subs_epu16(low, a));
                        low = _mm_sub_epi16(low, _mm_subs_epu16(low, b));
                        high = _mm_max_epi16(high, _mm_max_epi16(a, b));
                    }
                    _mm_add_epi16(
                        constrain_lanes(_mm_sub_epi16(a, px), strength, shift),
                        constrain_lanes(_mm_sub_epi16(b, px), strength, shift),
                    )
                };
                if pri != 0 {
                    let tap = if pri & 1 != 0 { 3 } else { 4 - 2 * k };
                    sum = _mm_add_epi16(
                        sum,
                        _mm_mullo_epi16(pair(dir + 2, pri, ps), _mm_set1_epi16(tap as i16)),
                    );
                }
                if sec != 0 {
                    let s = _mm_add_epi16(pair(dir, sec, ss), pair(dir + 4, sec, ss));
                    sum = _mm_add_epi16(sum, if k == 0 { _mm_add_epi16(s, s) } else { s });
                }
            }
            let bias = _mm_add_epi16(_mm_set1_epi16(8), _mm_srai_epi16::<15>(sum));
            let mut val = _mm_add_epi16(px, _mm_srai_epi16::<4>(_mm_add_epi16(sum, bias)));
            if pri != 0 && sec != 0 {
                val = _mm_max_epi16(low, _mm_min_epi16(high, val));
            }
            let line = dst + y as isize * dst.pixel_stride::<BitDepth8>();
            let out = &mut *line.slice_mut::<BitDepth8>(W);
            let result = _mm_packus_epi16(val, val);
            // The mutable guard covers all W output bytes.
            if W == 8 {
                _mm_storel_epi64(out.as_mut_ptr().cast(), result)
            } else {
                out.as_mut_ptr()
                    .cast::<i32>()
                    .write_unaligned(_mm_cvtsi128_si32(result))
            }
        }
    }
}
