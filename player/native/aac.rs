use super::*;
use symphonia::core::{
    codecs::{
        CodecParameters, Decoder, DecoderOptions, CODEC_TYPE_AAC, CODEC_TYPE_ALAC, CODEC_TYPE_FLAC,
        CODEC_TYPE_MP1, CODEC_TYPE_MP2, CODEC_TYPE_MP3,
    },
    errors::Error,
    formats::Packet,
};
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Aac,
    Surround,
    Lossless,
    Mpeg,
    Vorbis,
}
pub(super) struct DecoderState {
    mode: Mode,
    codec: Box<dyn Decoder>,
    pcm: crate::pcm16::Interleaved,
    delay: u64,
    target: u64,
    damaged: u8,
}
pub(super) fn descriptor(data: &[u8], tag: u8) -> Option<&[u8]> {
    if *data.first()? != tag {
        return None;
    }
    let mut n = 0usize;
    for i in 1..=4 {
        let b = *data.get(i)?;
        n = (n << 7) | (b & 127) as usize;
        if b & 128 == 0 {
            return data.get(i + 1..i + 1 + n);
        }
    }
    None
}
impl DecoderState {
    pub(super) fn open(esds: &[u8], rate: u32, delay: u64, ch: u16) -> Option<(Self, u8)> {
        let es = descriptor(esds.get(4..)?, 3)?;
        if es.get(2)? & 0xe0 != 0 {
            return None;
        }
        let cfg = descriptor(es.get(3..)?, 4)?;
        if matches!(*cfg.first()?, 0x69 | 0x6b) {
            return Self::mpeg(3, rate, ch as u64, delay);
        }
        if *cfg.first()? != 0x40 {
            return None;
        }
        let asc = descriptor(cfg.get(13..)?, 5)?;
        Self::from_asc(asc, rate, delay)
    }
    pub(super) fn from_asc(asc: &[u8], rate: u32, delay: u64) -> Option<(Self, u8)> {
        let header = u16::from_be_bytes(asc.get(..2)?.try_into().ok()?);
        let channels = ((header >> 3) & 15) as u8;
        let rates = [
            96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
        ];
        if header >> 11 != 2
            || header & 7 != 0
            || *rates.get(((header >> 7) & 15) as usize)? != rate
            || !matches!(channels, 1 | 2 | 6)
            || asc.len() > 64
            || delay > 4096
        {
            return None;
        }
        let mut p = CodecParameters::new();
        p.for_codec(CODEC_TYPE_AAC)
            .with_sample_rate(rate)
            .with_extra_data(asc.into());
        let codec = symphonia::default::get_codecs()
            .make(&p, &DecoderOptions::default())
            .ok()?;
        Some((
            Self {
                codec,
                mode: if channels == 6 {
                    Mode::Surround
                } else {
                    Mode::Aac
                },
                pcm: Default::default(),
                delay,
                damaged: 0,
                target: delay,
            },
            channels.min(2),
        ))
    }
    // Matroska stores the native FLAC marker and metadata headers.
    // Symphonia expects just the 34-byte STREAMINFO block.
    pub(super) fn flac(private: &[u8], rate: u32) -> Option<(Self, u8)> {
        let meta = private.strip_prefix(b"fLaC")?;
        if meta.first()? & 127 != 0 || meta.get(1..4)? != [0, 0, 34] {
            return None;
        }
        let info = meta.get(4..38)?;
        let fields = u32::from_be_bytes(info[10..14].try_into().ok()?);
        let channels = ((fields >> 9) & 7) as u8 + 1;
        if fields >> 12 != rate
            || ((fields >> 4) & 31) >= 24
            || channels > 2
            || !(8000..=192000).contains(&rate)
        {
            return None;
        }
        let mut p = CodecParameters::new();
        p.for_codec(CODEC_TYPE_FLAC)
            .with_sample_rate(rate)
            .with_extra_data(info.into());
        let codec = symphonia::default::get_codecs()
            .make(&p, &DecoderOptions::default())
            .ok()?;
        Some((
            Self {
                codec,
                mode: Mode::Lossless,
                pcm: Default::default(),
                delay: 0,
                damaged: 0,
                target: 0,
            },
            channels,
        ))
    }
    fn vorbis_decoder(
        private: &[u8],
        rate: u32,
        ch: u64,
    ) -> Option<symphonia_codec_vorbis::VorbisDecoder> {
        if !(1..=2).contains(&ch) || private.len() > 1 << 20 {
            return None;
        }
        let mut tail = private.strip_prefix(&[2])?;
        let mut lengths = [0usize; 2];
        for len in &mut lengths {
            loop {
                let (&n, b) = tail.split_first()?;
                tail = b;
                *len += n as usize;
                if n != 255 {
                    break;
                }
            }
        }
        let ident = tail.get(..lengths[0])?;
        let setup = tail.get(lengths[0] + lengths[1]..)?;
        if !ident.starts_with(b"\x01vorbis")
            || !setup.starts_with(b"\x05vorbis")
            || *ident.get(11)? as u64 != ch
            || u32::from_le_bytes(ident.get(12..16)?.try_into().ok()?) != rate
        {
            return None;
        }
        let mut p = CodecParameters::new();
        p.for_codec(symphonia::core::codecs::CODEC_TYPE_VORBIS)
            .with_sample_rate(rate)
            .with_extra_data([ident, setup].concat().into_boxed_slice());
        symphonia_codec_vorbis::VorbisDecoder::try_new(&p, &DecoderOptions::default()).ok()
    }
    pub(super) fn vorbis_blocks(private: &[u8], rate: u32, ch: u64) -> Option<Box<[u16; 256]>> {
        Some(Box::new(
            Self::vorbis_decoder(private, rate, ch)?.packet_blocks(),
        ))
    }
    pub(super) fn vorbis(private: &[u8], rate: u32, ch: u64) -> Option<(Self, u8)> {
        let codec = Box::new(Self::vorbis_decoder(private, rate, ch)?);
        Some((
            Self {
                mode: Mode::Vorbis,
                codec,
                pcm: Default::default(),
                delay: 0,
                damaged: 0,
                target: 0,
            },
            ch as u8,
        ))
    }
    pub(super) fn mpeg(layer: u8, rate: u32, channels: u64, delay: u64) -> Option<(Self, u8)> {
        if !(1..=2).contains(&channels) || !(8000..=48000).contains(&rate) || delay > 8192 {
            return None;
        }
        let mut p = CodecParameters::new();
        p.for_codec(match layer {
            1 => CODEC_TYPE_MP1,
            2 => CODEC_TYPE_MP2,
            3 => CODEC_TYPE_MP3,
            _ => return None,
        })
        .with_sample_rate(rate);
        let codec = symphonia::default::get_codecs()
            .make(&p, &DecoderOptions::default())
            .ok()?;
        Some((
            Self {
                mode: Mode::Mpeg,
                codec,
                pcm: Default::default(),
                delay,
                damaged: 0,
                target: delay,
            },
            channels as u8,
        ))
    }
    pub(super) fn alac(config: &[u8], rate: u32, delay: u64) -> Option<(Self, u8)> {
        let channels = *config.get(9)?;
        if !matches!(config.len(), 24 | 48)
            || !(1..=2).contains(&channels)
            || u32::from_be_bytes(config[20..24].try_into().ok()?) != rate
            || u32::from_be_bytes(config[..4].try_into().ok()?) > 65535
        {
            return None;
        }
        let mut p = CodecParameters::new();
        p.for_codec(CODEC_TYPE_ALAC)
            .with_sample_rate(rate)
            .with_extra_data(config.into());
        let codec = symphonia::default::get_codecs()
            .make(&p, &DecoderOptions::default())
            .ok()?;
        Some((
            Self {
                mode: Mode::Lossless,
                codec,
                pcm: Default::default(),
                delay,
                damaged: 0,
                target: delay,
            },
            channels,
        ))
    }
    // MPEG layers II/III can also arrive under an mp4a sample entry.
    pub(super) fn is_aac_lc(&self) -> bool {
        matches!(self.mode, Mode::Aac | Mode::Surround)
    }
    pub(super) fn delay(&self) -> u64 {
        self.delay
    }
    pub(super) fn seek(&mut self, idx: &Index, t: f64) -> usize {
        self.codec.reset();
        self.damaged = 0;
        self.target = (t * idx.scale as f64).round() as u64;
        self.target = self.target.saturating_add(self.delay);
        // Restore the MP3 bit reservoir and AAC filter bank on seek.
        idx.entries
            .partition_point(|e| e.tick <= self.target)
            .saturating_sub(match self.mode {
                Mode::Lossless => 1,
                Mode::Aac | Mode::Surround => 3,
                Mode::Mpeg => 16,
                Mode::Vorbis => 2,
            })
    }
    pub(super) fn read(
        &mut self,
        file: &mut File,
        index: &Index,
        next: &mut usize,
        channels: u8,
        out: &mut Vec<u8>,
        pts: &mut f64,
    ) -> Option<i32> {
        let aac = self.is_aac_lc();
        loop {
            let entry = index.entries.get(*next);
            if aac {
                // target is the next sample to present, including encoder delay.
                // Keep the next packet untouched while a gap plays. Seeking
                // into a gap therefore produces just the remaining silence.
                let until = entry.map_or(index.end, |e| e.tick);
                if self.target < until {
                    let count = (until - self.target).min(1024);
                    out.clear();
                    out.resize(count as usize * channels as usize * 2, 0);
                    *pts = index.seconds(self.target - self.delay);
                    self.target += count;
                    return Some(1);
                }
            }
            let Some(e) = entry else { return Some(0) };
            *next += 1;
            let mut end = index.entries.get(*next).map_or(index.end, |x| x.tick);
            if aac {
                // A long stts duration is not a request for more decoded PCM.
                // Decode exactly one access unit, retaining a shorter final edit.
                end = end.min(e.tick.checked_add(1024)?);
            }
            let (max_bytes, max_samples) = match self.mode {
                Mode::Lossless => (1 << 20, 65535),
                Mode::Mpeg => (8192, 1152),
                Mode::Vorbis => (1 << 20, 8192),
                Mode::Aac | Mode::Surround => (65536, 1024),
            };
            if e.size > max_bytes
                || end < e.tick
                || (end == e.tick && self.mode != Mode::Vorbis)
                || end - e.tick > max_samples
            {
                return None;
            }
            let mut buf = vec![0u8; e.size as usize].into_boxed_slice();
            at(file, e.offset, &mut buf)?;
            let packet = Packet::new_from_boxed_slice(0, e.tick, end - e.tick, buf);
            let samples = match self.codec.decode(&packet) {
                Ok(samples) => samples,
                Err(err) => {
                    // The file read already succeeded. Only conceal a damaged
                    // compressed packet with a known, validated duration. An
                    // unsupported stream or persistent failure needs another track.
                    let damaged = match err {
                        Error::DecodeError(_) => true,
                        Error::IoError(e) => e.kind() == std::io::ErrorKind::UnexpectedEof,
                        _ => false,
                    };
                    if !damaged || self.damaged >= 2 {
                        return None;
                    }
                    self.damaged += 1;
                    self.codec.reset();
                    let from = self.target.max(e.tick);
                    if end <= from {
                        continue;
                    }
                    out.clear();
                    out.resize((end - from) as usize * channels as usize * 2, 0);
                    *pts = index.seconds(from - self.delay);
                    self.target = end;
                    return Some(1);
                }
            };
            self.damaged = 0;
            if self.mode == Mode::Vorbis && samples.frames() == 0 && end <= self.target {
                continue;
            }
            if samples.spec().rate != index.scale
                || samples.spec().channels.count()
                    != if self.mode == Mode::Surround {
                        6
                    } else {
                        channels as usize
                    }
                || samples.frames() < (end - e.tick) as usize
                || samples.frames() > max_samples as usize
            {
                return None;
            }
            if end <= self.target {
                continue;
            }
            let from = e.tick.max(self.target);
            let pcm = self.pcm.convert(samples);
            super::write_pcm(
                out,
                pcm.get(
                    (from - e.tick) as usize * channels as usize
                        ..(end - e.tick) as usize * channels as usize,
                )?,
            );
            *pts = index.seconds(from - self.delay);
            if aac {
                self.target = end;
            }
            return Some(1);
        }
    }
}
