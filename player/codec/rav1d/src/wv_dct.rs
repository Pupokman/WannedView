// Eight independent rows per lane group. The second pass reads groups of
// eight columns, with the intermediate shift applied during transposition.
use super::*;
use crate::include::common::bitdepth::{AsPrimitive, BitDepth};
use crate::include::dav1d::picture::Rav1dPictureDataComponentOffset;
use crate::src::strided::Strided as _;
use std::array::from_fn;

#[derive(Clone, Copy, Default)]
#[repr(align(32))]
struct V([i32; 8]);
impl DctLane for V {
    #[inline(always)]
    fn clip(self, min: i32, max: i32) -> Self {
        Self(self.0.map(|x| x.clamp(min, max)))
    }
}
impl Add for V {
    type Output = Self;
    #[inline(always)]
    fn add(self, b: Self) -> Self {
        Self(from_fn(|i| self.0[i] + b.0[i]))
    }
}
impl Sub for V {
    type Output = Self;
    #[inline(always)]
    fn sub(self, b: Self) -> Self {
        Self(from_fn(|i| self.0[i] - b.0[i]))
    }
}
impl Neg for V {
    type Output = Self;
    #[inline(always)]
    fn neg(self) -> Self {
        Self(self.0.map(|x| -x))
    }
}
impl Add<i32> for V {
    type Output = Self;
    #[inline(always)]
    fn add(self, b: i32) -> Self {
        Self(self.0.map(|x| x + b))
    }
}
impl Mul<i32> for V {
    type Output = Self;
    #[inline(always)]
    fn mul(self, b: i32) -> Self {
        Self(self.0.map(|x| x * b))
    }
}
impl Shr<i32> for V {
    type Output = Self;
    #[inline(always)]
    fn shr(self, b: i32) -> Self {
        Self(self.0.map(|x| x >> b))
    }
}

#[target_feature(enable = "avx2")]
fn transform(v: &mut [V; 64], len: usize) {
    let stride = NonZeroUsize::MIN;
    match len {
        8 => inv_dct8_1d_internal_c(v, stride, -32768, 32767, 0),
        16 => inv_dct16_1d_internal_c(v, stride, -32768, 32767, 0),
        32 => inv_dct32_1d_internal_c(v, stride, -32768, 32767, 0),
        64 => dct64(v, stride, -32768, 32767),
        _ => unreachable!(),
    }
}

#[target_feature(enable = "avx2")]
pub(in crate::src) fn block<BD: BitDepth>(
    dst: Rav1dPictureDataComponentOffset,
    coeff: &mut [BD::Coef],
    w: usize,
    h: usize,
    shift: u8,
    bd: BD,
) {
    let (sw, sh) = (w.min(32), h.min(32));
    let mut small;
    let mut large;
    let scratch: &mut [V] = if sh * w <= 512 {
        small = [V::default(); 64];
        &mut small
    } else {
        large = [V::default(); 256];
        &mut large
    };
    let mut v = [V::default(); 64];
    let bias = (1i32 << shift) >> 1;
    for group in 0..sh / 8 {
        let mut nonzero = 0;
        for x in 0..sw {
            let base = x * sh + group * 8;
            let values = &coeff[base..base + 8];
            let t = V(from_fn(|j| values[j].as_::<i32>()));
            nonzero |= t.0.iter().fold(0, |a, x| a | x);
            v[x] = if w == h * 2 || h == w * 2 {
                (t * 181 + 128) >> 8
            } else {
                t
            };
        }
        if nonzero == 0 {
            continue;
        }
        // SAFETY: this function also requires AVX2.
        transform(&mut v, w);
        for x in 0..w {
            scratch[group * w + x] = ((v[x] + bias) >> i32::from(shift)).clip(-32768, 32767);
        }
    }
    coeff.fill(0.as_());
    for x in (0..w).step_by(8) {
        for group in 0..sh / 8 {
            let input = &scratch[group * w + x..][..8];
            for j in 0..8 {
                v[group * 8 + j] = V(from_fn(|i| input[i].0[j]));
            }
        }
        // SAFETY: AVX2 is available. For length 64 the first 32 entries
        // are the only inputs, as required by the reduced AV1 transform.
        transform(&mut v, h);
        for y in 0..h {
            let line = dst + y as isize * dst.pixel_stride::<BD>() + x;
            let out = &mut *line.slice_mut::<BD>(8);
            let row = (v[y] + 8) >> 4;
            for i in 0..8 {
                out[i] = bd.iclip_pixel(out[i].as_::<i32>() + row.0[i]);
            }
        }
    }
}
