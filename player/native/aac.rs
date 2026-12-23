use super::*;
use symphonia::core::{
    audio::SampleBuffer,
    codecs::{CodecParameters, Decoder, DecoderOptions, CODEC_TYPE_AAC},
    formats::Packet,
};
pub(super) struct Aac {
    codec: Box<dyn Decoder>,
    pcm: Option<SampleBuffer<i16>>,
    delay: u64,
    target: u64,
}
fn descriptor(data: &[u8], tag: u8) -> Option<&[u8]> {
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
impl Aac {
    pub(super) fn open(esds: &[u8], rate: u32, delay: u64) -> Option<(Self, u8)> {
        let es = descriptor(esds.get(4..)?, 3)?;
        if es.get(2)? & 0xe0 != 0 {
            return None;
        }
        let cfg = descriptor(es.get(3..)?, 4)?;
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
            || !(1..=2).contains(&channels)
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
                pcm: None,
                delay,
                target: delay,
            },
            channels,
        ))
    }
    pub(super) fn delay(&self) -> u64 {
        self.delay
    }
    pub(super) fn seek(&mut self, idx: &Index, t: f64) -> usize {
        self.codec.reset();
        self.target = (t * idx.scale as f64).round() as u64;
        self.target = self.target.saturating_add(self.delay);
        // Decode two preceding access units for filter-bank overlap.
        idx.entries
            .partition_point(|e| e.tick <= self.target)
            .saturating_sub(3)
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
        while let Some(e) = index.entries.get(*next) {
            *next += 1;
            let end = index.entries.get(*next).map_or(index.end, |x| x.tick);
            if e.size > 65536 || end <= e.tick || end - e.tick > 1024 {
                return None;
            }
            let mut buf = vec![0u8; e.size as usize].into_boxed_slice();
            at(file, e.offset, &mut buf)?;
            let packet = Packet::new_from_boxed_slice(0, e.tick, end - e.tick, buf);
            let samples = self.codec.decode(&packet).ok()?;
            if samples.spec().rate != index.scale
                || samples.spec().channels.count() != channels as usize
                || samples.frames() != 1024
            {
                return None;
            }
            if end <= self.target {
                continue;
            }
            let from = e.tick.max(self.target);
            let pcm = self
                .pcm
                .get_or_insert_with(|| SampleBuffer::new(1024, *samples.spec()));
            pcm.copy_interleaved_ref(samples);
            super::write_pcm(
                out,
                pcm.samples().get(
                    (from - e.tick) as usize * channels as usize
                        ..(end - e.tick) as usize * channels as usize,
                )?,
            );
            *pts = index.seconds(from - self.delay);
            return Some(1);
        }
        Some(0)
    }
}
