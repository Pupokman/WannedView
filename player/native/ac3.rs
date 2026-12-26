//! Frame-based AC-3, E-AC-3 and DTS core. Timestamps are in samples.
//! DTS-HD extensions may follow the core in a Matroska block.
use super::*;
use oxideav_core::{CodecId, CodecParameters, Decoder, Frame, Packet, TimeBase};

#[derive(Default, Clone, Copy, PartialEq)]
pub(super) enum Codec {
    #[default]
    Ac3,
    Enhanced,
    Dts,
    Ac4,
}
impl Codec {
    // Returns byte size, sample rate and samples per channel.
    pub(super) fn header(self, h: &[u8]) -> Option<(u32, u32, u32)> {
        if self == Self::Ac4 {
            return ac4::info(h);
        }
        if self == Self::Dts {
            if !h.starts_with(&[0x7f, 0xfe, 0x80, 1]) {
                return None;
            }
            let d = oxideav_dts::parse_frame_header(h).ok()?;
            if d.amode > 9 {
                return None;
            }
            return Some((
                d.frame_size_bytes as u32,
                d.sample_rate_hz()?,
                (d.blocks_per_frame as u32 + 1) * 32,
            ));
        }
        if h.len() < 6 || h[..2] != [11, 119] {
            return None;
        }
        let bsid = h[5] >> 3;
        if self == Self::Ac3 && bsid <= 8 {
            let sync = oxideav_ac3::syncinfo::parse(h).ok()?;
            return Some((sync.frame_length, sync.sample_rate, 1536));
        }
        if self != Self::Enhanced || !(11..=16).contains(&bsid) || h[2] >> 6 == 1 {
            return None;
        }
        let len = 2 * (1 + ((u16::from_be_bytes([h[2], h[3]]) & 2047) as u32));
        let rate = h[4] >> 6;
        let code = ((h[4] >> 4) & 3) as usize;
        let (hz, blocks) = if rate == 3 {
            (*[24000, 22050, 16000].get(code)?, 6)
        } else {
            ([48000, 44100, 32000][rate as usize], [1, 2, 3, 6][code])
        };
        (len >= 6).then_some((len, hz, blocks * 256))
    }
}
#[derive(Default)]
pub(super) struct AudioDecoder {
    kind: Codec,
    layout: oxideav_ac3::eac3::JocLayout,
    codec: Option<Box<dyn Decoder>>,
    target: u64,
    pub(super) delay: u64,
    joc: bool,
}
impl AudioDecoder {
    pub(super) fn new(kind: Codec, delay: u64) -> Self {
        Self {
            kind,
            delay,
            target: delay,
            ..Default::default()
        }
    }
    pub(super) fn name(&self) -> &'static str {
        match self.kind {
            Codec::Ac3 => "Dolby Digital",
            Codec::Enhanced if self.joc => "Dolby Atmos (DD+ JOC)",
            Codec::Enhanced => "Dolby Digital Plus",
            Codec::Dts => "DTS Core",
            Codec::Ac4 => "Dolby AC-4",
        }
    }
    pub(super) fn surround(&self) -> bool {
        matches!(self.kind, Codec::Ac3 | Codec::Enhanced)
    }
    pub(super) fn set_output(&mut self, ch: u8) {
        use oxideav_ac3::eac3::JocLayout::*;
        self.layout = match ch {
            8 => Surround71,
            6 => Surround51,
            _ => Stereo,
        };
        self.codec = None;
    }
    pub(super) fn seek(&mut self, idx: &Index, t: f64) -> usize {
        self.codec = None;
        self.target = ((t * idx.scale as f64).round() as u64).saturating_add(self.delay);
        idx.near(idx.seconds(self.target)).saturating_sub(
            if matches!(self.kind, Codec::Dts | Codec::Ac4 | Codec::Enhanced) {
                8
            } else {
                2
            },
        )
    }
    pub(super) fn read(
        &mut self,
        file: &mut File,
        index: &Index,
        next: &mut usize,
        out: &mut Vec<u8>,
        pts: &mut f64,
    ) -> Option<i32> {
        if self.codec.is_none() {
            let id = match self.kind {
                Codec::Ac3 => "ac3",
                Codec::Enhanced => "eac3",
                Codec::Dts => "dts",
                Codec::Ac4 => "ac4",
            };
            let mut params = CodecParameters::audio(CodecId::new(id));
            params.channels = Some(self.layout.channel_count());
            self.codec = Some(if self.kind == Codec::Ac4 {
                oxideav_ac4::decoder::make_decoder(&params).ok()?
            } else if self.kind == Codec::Dts {
                oxideav_dts::make_decoder(&params).ok()?
            } else if self.kind == Codec::Enhanced || self.layout.channel_count() > 2 {
                // Reconstruct JOC objects when an actual presentation is
                // present. Non-JOC frames retain their channel-based mix.
                let options =
                    oxideav_ac3::decoder::Eac3DecoderOptions::new().with_joc_layout(self.layout);
                oxideav_ac3::decoder::make_eac3_decoder_with_options(&params, &options).ok()?
            } else {
                oxideav_ac3::decoder::make_decoder(&params).ok()?
            });
        }
        let codec = self.codec.as_mut()?;
        while let Some(e) = index.entries.get(*next) {
            if !(6..=131072).contains(&e.size) {
                return None;
            }
            let mut data = region(file, e.offset, e.size as u64)?;
            if self.kind == Codec::Enhanced && !self.joc && (*next < 4 || *next % 32 == 0) {
                self.joc = signals_joc(&data);
            }
            let (bytes, hz, n) = self.kind.header(&data)?;
            if bytes > e.size || hz != index.scale || (self.kind == Codec::Ac3 && bytes != e.size) {
                return None;
            }
            if self.kind == Codec::Dts {
                data.truncate(bytes as usize);
            }
            let amode = if self.kind == Codec::Dts {
                oxideav_dts::parse_frame_header(&data).ok()?.amode
            } else {
                0
            };
            let packet = Packet::new(0, TimeBase::new(1, index.scale as i64), data);
            codec.send_packet(&packet).ok()?;
            let Frame::Audio(mut frame) = codec.receive_frame().ok()? else {
                return None;
            };
            *next += 1;
            if frame.samples != n {
                return None;
            }
            let len = index.end.checked_sub(e.tick)?.min(n as u64) as usize;
            let skip = self.target.saturating_sub(e.tick).min(len as u64) as usize;
            if skip == len {
                continue;
            }
            if self.kind == Codec::Dts {
                stereo(&frame.data, n as usize, amode, skip..len, out)?;
            } else {
                if frame.data.len() != 1 {
                    return None;
                }
                let pcm = frame.data.pop()?;
                let stride = 2 * self.layout.channel_count() as usize;
                if pcm.len() == n as usize * stride {
                    *out = pcm;
                    out.truncate(len * stride);
                    if skip > 0 {
                        out.drain(..stride * skip);
                    }
                    if stride == 16 {
                        // SDL 7.1 orders back before side surrounds.
                        for frame in out.chunks_exact_mut(16) {
                            frame[8..].rotate_left(4);
                        }
                    }
                } else if stride != 4 {
                    return None;
                } else if pcm.len() == n as usize * 2 {
                    out.clear();
                    for s in pcm[2 * skip..2 * len].chunks_exact(2) {
                        out.extend_from_slice(s);
                        out.extend_from_slice(s);
                    }
                } else {
                    return None;
                }
            }
            *pts = index.seconds(e.tick + skip as u64 - self.delay);
            return Some(1);
        }
        Some(0)
    }
}
// DTS Core order is C,L,R,SL,SR for 3/2. LFE has no full-range
// counterpart. Normalize the fold-down so coherent peaks cannot wrap.
fn stereo(
    p: &[Vec<u8>],
    n: usize,
    mode: u8,
    range: std::ops::Range<usize>,
    out: &mut Vec<u8>,
) -> Option<()> {
    let ch = *[1, 2, 2, 2, 2, 3, 3, 4, 4, 5].get(mode as usize)?;
    if !(ch..=ch + 1).contains(&p.len()) || p.iter().any(|x| x.len() != n * 4) {
        return None;
    }
    let c = usize::from(matches!(mode, 5 | 7 | 9));
    let rear = usize::from(mode >= 6);
    let gain = 1. / (65536. * (1. + std::f32::consts::FRAC_1_SQRT_2 * (c + rear) as f32));
    out.clear();
    out.reserve(range.len() * 4);
    for i in range {
        let s = |a: usize| i32::from_le_bytes(p[a][4 * i..4 * i + 4].try_into().unwrap()) as f32;
        let centre = if c == 1 { s(0) } else { 0. };
        for k in 0..2 {
            let surround = if rear > 0 {
                s((c + 2 + k).min(ch - 1))
            } else {
                0.
            };
            let val = (s((c + k).min(ch - 1))
                + (centre + surround) * std::f32::consts::FRAC_1_SQRT_2)
                * gain;
            out.extend_from_slice(&(val.round_ties_even() as i16).to_le_bytes())
        }
    }
    Some(())
}
#[test]
fn enhanced_header() {
    for (code, frames) in [256, 512, 768, 1536].into_iter().enumerate() {
        assert_eq!(
            Codec::Enhanced.header(&[11, 119, 0, 127, (code as u8) << 4, 128]),
            Some((256, 48000, frames))
        );
    }
    assert_eq!(Codec::Enhanced.header(&[11, 119, 0, 127, 0xf0, 128]), None);
    assert_eq!(Codec::Ac3.header(&[11, 119, 0, 127, 0, 128]), None);
}

pub(super) fn signals_joc(data: &[u8]) -> bool {
    use oxideav_ac3::eac3::{bsi, joc};
    let Some(body) = data.get(2..) else {
        return false;
    };
    if let Ok(bsi) = bsi::parse(body) {
        return bsi.addbsi.as_ref().is_some_and(|info| {
            matches!(joc::parse_ec3_extension_type_a(info.payload()), Ok(Some(_)))
        });
    }
    false
}
