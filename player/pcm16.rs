//! Shared output conversion for standalone audio and embedded sound tracks.
use symphonia::core::audio::{AudioBufferRef, SampleBuffer, Signal};

#[derive(Default)]
pub(crate) struct Interleaved {
    stereo: Vec<i16>,
    general: Option<SampleBuffer<i16>>,
    fast: bool,
}
impl Interleaved {
    pub fn current(&mut self) -> Option<&mut [i16]> {
        if self.fast {
            Some(&mut self.stereo)
        } else {
            Some(self.general.as_mut()?.samples_mut())
        }
    }
    pub fn convert(&mut self, samples: AudioBufferRef<'_>) -> &mut [i16] {
        let n = samples.frames();
        let ch = samples.spec().channels.count();
        // MPEG-4 5.1 after remapping to FL FR C LFE SL SR.
        // Use normalized centre and surround contributions, omit LFE.
        if ch == 6 {
            if let AudioBufferRef::F32(b) = &samples {
                self.fast = true;
                self.stereo.resize(n * 2, 0);
                let (l, r, c, sl, sr) = (b.chan(0), b.chan(1), b.chan(2), b.chan(4), b.chan(5));
                let k = std::f32::consts::FRAC_1_SQRT_2;
                let gain = 32768. / (1. + 2. * k);
                for (i, pair) in self.stereo.chunks_exact_mut(2).enumerate() {
                    pair[0] = ((l[i] + (c[i] + sl[i]) * k) * gain) as i16;
                    pair[1] = ((r[i] + (c[i] + sr[i]) * k) * gain) as i16;
                }
                return &mut self.stereo;
            }
        }
        self.fast = ch == 2 && matches!(&samples, AudioBufferRef::F32(_) | AudioBufferRef::S32(_));
        if self.fast {
            match &samples {
                AudioBufferRef::F32(b) => {
                    self.stereo.resize(n * 2, 0);
                    stereo_float(b.chan(0), b.chan(1), &mut self.stereo);
                    return &mut self.stereo;
                }
                AudioBufferRef::S32(b) => {
                    self.stereo.resize(n * 2, 0);
                    for ((l, r), pair) in b
                        .chan(0)
                        .iter()
                        .zip(b.chan(1))
                        .zip(self.stereo.chunks_exact_mut(2))
                    {
                        pair[0] = (*l >> 16) as i16;
                        pair[1] = (*r >> 16) as i16;
                    }
                    return &mut self.stereo;
                }
                _ => {}
            }
        }
        if self.general.as_ref().is_none_or(|b| b.capacity() < n * ch) {
            self.general = Some(SampleBuffer::new(
                samples.capacity() as u64,
                *samples.spec(),
            ));
        }
        let dst = self.general.as_mut().unwrap();
        dst.copy_interleaved_ref(samples);
        dst.samples_mut()
    }
}
fn stereo_float(l: &[f32], r: &[f32], dst: &mut [i16]) {
    assert_eq!(l.len(), r.len());
    assert_eq!(l.len() * 2, dst.len());
    #[cfg(target_arch = "x86_64")]
    let done = if std::is_x86_feature_detected!("avx2") {
        // Lengths above guarantee two output samples per input frame.
        unsafe { float_avx(l, r, dst) }
    } else {
        0
    };
    #[cfg(not(target_arch = "x86_64"))]
    let done = 0;
    for i in done..l.len() {
        dst[2 * i] = (l[i] * 32768.) as i16;
        dst[2 * i + 1] = (r[i] * 32768.) as i16;
    }
}
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn float_avx(l: &[f32], r: &[f32], dst: &mut [i16]) -> usize {
    use std::arch::x86_64::*;
    let mask = _mm256_broadcastsi128_si256(_mm_setr_epi8(
        0, 1, 8, 9, 2, 3, 10, 11, 4, 5, 12, 13, 6, 7, 14, 15,
    ));
    let convert = |p| {
        let x = _mm256_loadu_ps(p);
        let v = _mm256_and_ps(x, _mm256_cmp_ps::<_CMP_ORD_Q>(x, x));
        let f = _mm256_min_ps(_mm256_set1_ps(1.), _mm256_max_ps(v, _mm256_set1_ps(-1.)));
        _mm256_cvttps_epi32(_mm256_mul_ps(f, _mm256_set1_ps(32768.)))
    };
    let mut i = 0;
    while i + 8 <= l.len() {
        let a = convert(l.as_ptr().add(i));
        let b = convert(r.as_ptr().add(i));
        let pairs = _mm256_shuffle_epi8(_mm256_packs_epi32(a, b), mask);
        _mm256_storeu_si256(dst.as_mut_ptr().add(i * 2).cast(), pairs);
        i += 8;
    }
    i
}
pub(crate) fn gain(samples: &mut [i16], vol: i32) {
    if vol == 100 {
        return;
    }
    if vol == 0 {
        samples.fill(0);
        return;
    }
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("avx2") && (1..100).contains(&vol) {
        // The vector loop handles complete groups only.
        let n = unsafe { gain_avx(samples, vol) };
        for s in &mut samples[n..] {
            *s = (*s as i32 * vol / 100) as i16;
        }
        return;
    }
    for s in samples {
        *s = (*s as i32 * vol / 100) as i16;
    }
}
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn gain_avx(samples: &mut [i16], vol: i32) -> usize {
    use std::arch::x86_64::*;
    // Signed product fits exactly in f32. The rounded reciprocal of 100
    // rounds multiples of 100 back to the exact integer, with the other
    // products at least 0.01 away from a truncation boundary.
    let scale = _mm256_set1_ps(vol as f32);
    let scale8 = |a| {
        _mm256_cvttps_epi32(_mm256_mul_ps(
            _mm256_mul_ps(_mm256_cvtepi32_ps(a), scale),
            _mm256_set1_ps(0.01),
        ))
    };
    let mut i = 0;
    while i + 16 <= samples.len() {
        let p = samples.as_mut_ptr().add(i).cast();
        let x = _mm256_loadu_si256(p);
        let sign = _mm256_srai_epi16::<15>(x);
        let a = scale8(_mm256_unpacklo_epi16(x, sign));
        let b = scale8(_mm256_unpackhi_epi16(x, sign));
        _mm256_storeu_si256(p, _mm256_packs_epi32(a, b));
        i += 16;
    }
    i
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn levels() {
        let input: Vec<_> = (i16::MIN..=i16::MAX).chain([-1, 0, 1]).collect();
        for vol in 0..=100 {
            let mut out = input.clone();
            gain(&mut out, vol);
            for (&a, &b) in input.iter().zip(&out) {
                assert_eq!(b, (a as i32 * vol / 100) as i16)
            }
        }
    }
    #[test]
    fn interleaving() {
        let f: Vec<_> = (0..1024)
            .map(|i| i as f32 / 401. - 1.3)
            .chain([
                f32::NAN,
                f32::INFINITY,
                f32::NEG_INFINITY,
                0.1,
                -0.3,
                -1.,
                1.,
                -0.001,
                0.4,
            ])
            .collect();
        let r: Vec<_> = f.iter().rev().copied().collect();
        for len in [1, 7, 8, 16, 1027, f.len()] {
            let mut out = vec![0; 2 * len];
            stereo_float(&f[..len], &r[..len], &mut out);
            for i in 0..len {
                assert_eq!(out[2 * i], (f[i] * 32768.) as i16);
                assert_eq!(out[2 * i + 1], (r[i] * 32768.) as i16);
            }
        }
    }
}
