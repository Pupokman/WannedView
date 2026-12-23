use super::*;
enum Reader {
    Basic(opus_decoder::OpusDecoder),
    Surround(opus_decoder::OpusMultistreamDecoder, usize),
}
// Opus family 1 uses Vorbis channel order. Fold 5.1 or 7.1 to a
// stereo pair. Preserve headroom and avoid duplicating the LFE.
fn stereo(samples: &mut [i16], n: usize, ch: usize) {
    for i in 0..n {
        let f = &samples[i * ch..(i + 1) * ch];
        let mix = |front: usize, side: usize| -> i16 {
            let mut v = 256 * i32::from(f[front]) + 181 * (i32::from(f[1]) + i32::from(f[side]));
            if ch == 8 {
                v += 181 * i32::from(f[side + 2]);
            }
            (v / if ch == 8 { 799 } else { 618 }) as i16
        };
        let (l, r) = (mix(0, 3), mix(2, 4));
        samples[2 * i] = l;
        samples[2 * i + 1] = r;
    }
}
pub(super) struct Opus {
    codec: Reader,
    pcm: Vec<i16>,
    packet: Vec<u8>,
    pub(super) channels: u8,
    pub(super) delay: u64,
    target: u64,
    gain: f32,
}
impl Opus {
    pub(super) fn open(head: &[u8], delay_ns: u64) -> Option<Self> {
        if !head.starts_with(b"OpusHead")
            || head.len() < 19
            || head[8] > 15
            || !matches!((head[18], head[9]), (0, 1 | 2) | (1, 6 | 8))
            || delay_ns > 1_000_000_000
        {
            return None;
        }
        let channels = head[9];
        let gain = 10f32.powf(i16::from_le_bytes([head[16], head[17]]) as f32 / 5120.);
        let delay = if delay_ns != 0 {
            (delay_ns * 48000 + 500_000_000) / 1_000_000_000
        } else {
            u16::from_le_bytes([head[10], head[11]]) as u64
        };
        let count = channels as usize;
        let codec = if head[18] == 0 {
            Reader::Basic(opus_decoder::OpusDecoder::new(48000, count).ok()?)
        } else {
            let map = head.get(21..21 + count)?;
            if head[19] as usize + head[20] as usize != count {
                return None;
            }
            Reader::Surround(
                opus_decoder::OpusMultistreamDecoder::new(
                    48000,
                    count,
                    head[19] as usize,
                    head[20] as usize,
                    map,
                )
                .ok()?,
                count,
            )
        };
        Some(Self {
            codec,
            pcm: vec![0; 5760 * channels as usize],
            packet: vec![],
            channels: channels.min(2),
            delay,
            target: delay,
            gain,
        })
    }
    pub(super) fn seek(&mut self, index: &Index, t: f64) -> usize {
        match &mut self.codec {
            Reader::Basic(d) => d.reset(),
            Reader::Surround(d, _) => d.reset(),
        }
        self.target = ((t * 48000.).round() as u64).saturating_add(self.delay);
        let pre = self.target.saturating_sub(3840);
        index
            .entries
            .partition_point(|e| e.tick <= pre)
            .saturating_sub(1)
    }
    pub(super) fn read(
        &mut self,
        file: &mut File,
        index: &Index,
        next: &mut usize,
        out: &mut Vec<u8>,
        pts: &mut f64,
    ) -> Option<i32> {
        while let Some(e) = index.entries.get(*next) {
            *next += 1;
            if e.size > 65536 {
                return None;
            }
            self.packet.resize(e.size as usize, 0);
            at(file, e.offset, &mut self.packet)?;
            let n = match &mut self.codec {
                Reader::Basic(d) => d.decode(&self.packet, &mut self.pcm, false).ok()?,
                Reader::Surround(d, ch) => {
                    let n = d.decode(&self.packet, &mut self.pcm, false).ok()?;
                    stereo(&mut self.pcm, n, *ch);
                    n
                }
            } as u64;
            let end = (e.tick + n).min(index.end);
            let from = e.tick.max(self.target);
            if end <= from {
                continue;
            }
            let ch = self.channels as usize;
            let samples = self
                .pcm
                .get((from - e.tick) as usize * ch..(end - e.tick) as usize * ch)?;
            if self.gain == 1. {
                super::write_pcm(out, samples);
            } else {
                out.clear();
                out.reserve(samples.len() * 2);
                for &s in samples {
                    let v = (s as f32 * self.gain).round() as i16;
                    out.extend_from_slice(&v.to_le_bytes())
                }
            }
            *pts = index.seconds(from - self.delay);
            return Some(1);
        }
        Some(0)
    }
}

#[test]
fn surround_order() {
    let mut buf = [
        10000, 0, 0, 0, 0, 0, 0, 0, 10000, 0, 0, 0, 0, 10000, 0, 0, 0, 0,
    ];
    stereo(&mut buf, 3, 6);
    assert!(
        buf[0] > 0 && buf[1] == 0 && buf[2] == 0 && buf[3] > 0 && buf[4] == buf[5] && buf[4] > 0
    )
}
