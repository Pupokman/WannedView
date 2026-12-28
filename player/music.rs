mod au;
use std::{fs::File, path::Path};
use symphonia::core::{
    codecs::{Decoder, DecoderOptions},
    formats::{FormatReader, SeekMode, SeekTo},
    io::MediaSourceStream,
    probe::Hint,
    units::Time,
};
fn ogg_end(path: &Path) -> Option<u64> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = File::open(path).ok()?;
    let n = file.metadata().ok()?.len().min(65307) as usize;
    file.seek(SeekFrom::End(-(n as i64))).ok()?;
    let mut tail = vec![0; n];
    file.read_exact(&mut tail).ok()?;
    let p = tail.windows(5).rposition(|b| b == b"OggS\0")?;
    let end = &tail[p..];
    if end.get(5)? & 4 == 0 {
        return None;
    }
    Some(u64::from_le_bytes(end.get(6..14)?.try_into().ok()?))
}
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub(crate) enum Format {
    Int16,
    Int32,
    Float,
}
pub(crate) fn gain_wide(raw: &mut [u8], vol: i32) {
    if vol == 0 {
        raw.fill(0);
        return;
    }
    if vol == 100 && cfg!(target_endian = "little") {
        return;
    }
    for b in raw.chunks_exact_mut(4) {
        let value = i32::from_le_bytes(b[..].try_into().unwrap());
        let adjusted = (value as i64 * vol as i64 / 100) as i32;
        b.copy_from_slice(&adjusted.to_ne_bytes());
    }
}
struct Stream {
    wide: Option<Vec<u8>>,
    reader: Box<dyn FormatReader>,
    decoder: Option<Box<dyn Decoder>>,
    opus: Option<Box<opus_decoder::OpusDecoder>>,
    opus_pcm: Vec<i16>,
    opus_range: std::ops::Range<usize>,
    opus_gain: f32,
    opus_delay: usize,
    opus_left: usize,
    id: u32,
    buf: crate::pcm16::Interleaved,
    channels: usize,
    ready: bool,
    skip: usize,
    pub rate: u32,
    pub length: f64,
}
impl Stream {
    pub fn open(path: &Path, high: bool) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        if !matches!(
            ext.as_str(),
            "mp1"
                | "mp3"
                | "mp2"
                | "flac"
                | "ogg"
                | "opus"
                | "oga"
                | "wav"
                | "aif"
                | "aiff"
                | "m4a"
                | "m4b"
                | "alac"
                | "aac"
                | "caf"
                | "mka"
        ) {
            return None;
        }
        let source = MediaSourceStream::new(Box::new(File::open(path).ok()?), Default::default());
        let reader = symphonia::default::get_probe()
            .format(
                Hint::new().with_extension(&ext),
                source,
                &symphonia::core::formats::FormatOptions {
                    enable_gapless: matches!(ext.as_str(), "opus" | "ogg" | "oga"),
                    ..Default::default()
                },
                &Default::default(),
            )
            .ok()?
            .format;
        // Preserve track switching and video for containers with multiple streams.
        if reader.tracks().len() != 1 {
            return None;
        }
        let track = reader.default_track()?;
        let id = track.id;
        let p = &track.codec_params;
        let rate = p.sample_rate.unwrap_or(0);
        let channels = 0;
        let frames = p.n_frames?;
        let length = match p.time_base {
            Some(tb) => {
                let time = tb.calc_time(frames);
                time.seconds as f64 + time.frac
            }
            None => frames as f64 / rate as f64,
        };
        if !length.is_finite() || length <= 0. {
            return None;
        }
        let mut channels = channels;
        let mut opus_gain = 1.0;
        let (decoder, opus) = if p.codec == symphonia::core::codecs::CODEC_TYPE_OPUS {
            channels = p.channels?.count();
            if !(1..=2).contains(&channels) || rate != 48000 {
                return None;
            }
            if let Some(head) = p
                .extra_data
                .as_deref()
                .filter(|v| v.len() >= 19 && v.starts_with(b"OpusHead"))
            {
                if head[18] != 0 {
                    return None;
                }
                opus_gain = 10f32.powf(i16::from_le_bytes([head[16], head[17]]) as f32 / 5120.);
            }
            (
                None,
                Some(Box::new(
                    opus_decoder::OpusDecoder::new(rate, channels).ok()?,
                )),
            )
        } else {
            (
                Some(
                    symphonia::default::get_codecs()
                        .make(p, &DecoderOptions::default())
                        .ok()?,
                ),
                None,
            )
        };
        let opus_delay = if opus.is_some() {
            p.extra_data
                .as_deref()
                .filter(|v| v.starts_with(b"OpusHead") && v.len() >= 19)
                .map_or(p.delay.unwrap_or(0) as usize, |h| {
                    u16::from_le_bytes([h[10], h[11]]) as usize
                })
        } else {
            0
        };
        // Only trim from the last Ogg page if its granule is inside the
        // decoded stream. An edited or damaged EOS timestamp may overshoot.
        let playable = if opus.is_some() {
            let end = ogg_end(path).unwrap_or(frames).min(frames);
            end.saturating_sub(opus_delay as u64) as usize
        } else {
            0
        };
        let length = if playable > 0 {
            playable as f64 / 48000.
        } else {
            length
        };
        let wide = (high
            && p.codec == symphonia::core::codecs::CODEC_TYPE_FLAC
            && p.bits_per_sample.is_some_and(|bits| bits > 16))
        .then(Vec::new);
        let mut music = Self {
            wide,
            reader,
            decoder,
            opus,
            opus_gain,
            opus_range: 0..0,
            opus_pcm: vec![0; 5760 * channels],
            id,
            buf: Default::default(),
            channels,
            ready: false,
            skip: opus_delay,
            opus_delay,
            opus_left: playable,
            rate,
            length,
        };
        // Unsupported profiles must fall back before opening an audio device.
        if !music.fill().ok()? {
            return None;
        }
        music.ready = true;
        Some(music)
    }
    pub fn seek(&mut self, sec: f64) -> bool {
        let Ok(seek) = self.reader.seek(
            SeekMode::Accurate,
            SeekTo::Time {
                time: Time::from(sec),
                track_id: Some(self.id),
            },
        ) else {
            return false;
        };
        self.ready = false;
        self.skip = 0;
        if let Some(opus) = &mut self.opus {
            opus.reset();
            self.skip = (seek.required_ts.saturating_sub(seek.actual_ts) as usize)
                .saturating_add(self.opus_delay);
            self.opus_left = ((self.length - sec).max(0.) * 48000.).round() as usize;
            return true;
        }
        let Some(decoder) = &mut self.decoder else {
            return false;
        };
        if let Some(tb) = decoder.codec_params().time_base {
            let time = tb.calc_time(seek.required_ts.saturating_sub(seek.actual_ts));
            self.skip = ((time.seconds as f64 + time.frac) * self.rate as f64).round() as usize;
        }
        decoder.reset();
        true
    }
    fn fill(&mut self) -> Result<bool, ()> {
        loop {
            let packet = match self.reader.next_packet() {
                Ok(p) => p,
                Err(symphonia::core::errors::Error::IoError(e))
                    if e.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    return Ok(false)
                }
                Err(_) => return Err(()),
            };
            if packet.track_id() != self.id {
                continue;
            }
            if let Some(d) = &mut self.opus {
                let n = d
                    .decode(&packet.data, &mut self.opus_pcm, false)
                    .map_err(|_| ())?;
                if self.opus_left == 0 {
                    return Ok(false);
                }
                let start = 0;
                let end = n.min(self.opus_left.saturating_add(self.skip));
                if end <= start {
                    continue;
                }
                if self.skip >= end - start {
                    self.skip -= end - start;
                    continue;
                }
                self.opus_left -= end - start - self.skip;
                self.opus_range = (start + self.skip) * self.channels..end * self.channels;
                self.skip = 0;
                return Ok(true);
            }
            let samples = self
                .decoder
                .as_mut()
                .ok_or(())?
                .decode(&packet)
                .map_err(|_| ())?;
            if self.channels == 0 {
                self.channels = if samples.spec().channels.count() == 6
                    && matches!(samples, symphonia::core::audio::AudioBufferRef::F32(_))
                {
                    2
                } else {
                    samples.spec().channels.count()
                };
                self.rate = samples.spec().rate;
                if !(1..=2).contains(&self.channels) || !(8000..=192000).contains(&self.rate) {
                    return Err(());
                }
            }
            if samples.spec().channels.count() != self.channels
                && !(self.channels == 2
                    && samples.spec().channels.count() == 6
                    && matches!(samples, symphonia::core::audio::AudioBufferRef::F32(_)))
                || samples.spec().rate != self.rate
            {
                return Err(());
            }
            if samples.frames() <= self.skip {
                self.skip -= samples.frames();
                continue;
            }
            if let Some(raw) = self.wide.as_mut() {
                use symphonia::core::audio::{AudioBufferRef, Signal};
                let AudioBufferRef::S32(b) = samples else {
                    return Err(());
                };
                raw.resize(b.frames() * self.channels * 4, 0);
                if self.channels == 2 {
                    for ((l, r), p) in b.chan(0).iter().zip(b.chan(1)).zip(raw.chunks_exact_mut(8))
                    {
                        p[..4].copy_from_slice(&l.to_le_bytes());
                        p[4..].copy_from_slice(&r.to_le_bytes());
                    }
                } else {
                    for (x, p) in b.chan(0).iter().zip(raw.chunks_exact_mut(4)) {
                        p.copy_from_slice(&x.to_le_bytes());
                    }
                }
            } else {
                self.buf.convert(samples);
            }
            return Ok(true);
        }
    }
    fn block(&mut self) -> Result<Option<&mut [i16]>, ()> {
        if !self.ready && !self.fill()? {
            return Ok(None);
        }
        self.ready = false;
        let skip = std::mem::take(&mut self.skip) * self.channels;
        let block = if self.opus.is_some() {
            let b = &mut self.opus_pcm[self.opus_range.clone()];
            if self.opus_gain != 1. {
                for v in b.iter_mut() {
                    *v = (*v as f32 * self.opus_gain).round() as i16
                }
            }
            b
        } else {
            &mut self.buf.current().ok_or(())?[skip..]
        };
        Ok(Some(block))
    }
}
enum Source {
    Au(au::Audio),
    Indexed(Box<crate::native::lossless::FileAudio>),
    Wave(crate::wave::Wave),
    Stream(Stream),
}
pub struct Music {
    source: Source,
    pub format: Format,
    channels: usize,
    pub rate: u32,
    pub length: f64,
}
impl Music {
    pub fn open(path: &Path) -> Option<Self> {
        Self::open_mode(path, true)
    }
    pub fn open_mode(path: &Path, high: bool) -> Option<Self> {
        let ext = path.extension()?;
        if ext.eq_ignore_ascii_case("au") || ext.eq_ignore_ascii_case("snd") {
            let a = au::Audio::open(path, high)?;
            return Some(Self {
                format: a.format,
                rate: a.rate,
                length: a.duration(),
                channels: a.channels,
                source: Source::Au(a),
            });
        }
        if let Some(a) = crate::native::lossless::FileAudio::open(path, high) {
            return Some(Self {
                format: if a.wide { Format::Int32 } else { Format::Int16 },
                rate: a.rate,
                length: a.length,
                channels: a.channels as usize,
                source: Source::Indexed(Box::new(a)),
            });
        }
        if ext.eq_ignore_ascii_case("wav") {
            if let Some(w) = crate::wave::Wave::open(path) {
                return Some(Self {
                    format: if high { w.format() } else { Format::Int16 },
                    channels: w.channels,
                    rate: w.rate,
                    length: w.duration(),
                    source: Source::Wave(w),
                });
            }
        }
        let s = Stream::open(path, high)?;
        Some(Self {
            format: if s.wide.is_some() {
                Format::Int32
            } else {
                Format::Int16
            },
            channels: s.channels,
            rate: s.rate,
            length: s.length,
            source: Source::Stream(s),
        })
    }
    pub fn seek(&mut self, t: f64) -> bool {
        match &mut self.source {
            Source::Au(a) => a.seek(t),
            Source::Indexed(a) => a.seek(t),
            Source::Stream(s) => s.seek(t),
            Source::Wave(w) => w.seek(t),
        }
    }
    fn block(&mut self, volume: i32) -> Result<Option<&[i16]>, ()> {
        let samples = match &mut self.source {
            Source::Au(a) => a.block()?,
            Source::Indexed(_) => return Err(()),
            Source::Wave(w) => w.block()?,
            Source::Stream(s) => s.block()?,
        };
        let Some(block) = samples else {
            return Ok(None);
        };
        crate::pcm16::gain(block, volume);
        Ok(Some(block))
    }
    pub fn name(&self) -> Option<&str> {
        match &self.source {
            Source::Au(a) => Some(&a.name),
            Source::Indexed(a) => a.name(),
            _ => None,
        }
    }
    pub fn configure(&mut self, ch: u8) {
        if let Source::Indexed(a) = &mut self.source {
            a.configure(ch);
            self.channels = a.channels as usize;
        }
    }
    pub fn channels(&self) -> u8 {
        self.channels as u8
    }
    fn output(&mut self, volume: i32) -> Result<Option<&[u8]>, ()> {
        if matches!(self.source, Source::Indexed(_)) {
            let Source::Indexed(a) = &mut self.source else {
                unreachable!()
            };
            return a.output(volume);
        }
        if self.format == Format::Int16 {
            return Ok(self.block(volume)?.map(|s| {
                // An initialized i16 slice has no padding.
                unsafe { std::slice::from_raw_parts(s.as_ptr().cast(), std::mem::size_of_val(s)) }
            }));
        }
        match &mut self.source {
            Source::Au(a) => a.wide_block(volume),
            Source::Indexed(_) => unreachable!(),
            Source::Wave(w) => w.wide_block(volume),
            Source::Stream(s) => {
                if !s.ready && !s.fill()? {
                    return Ok(None);
                }
                s.ready = false;
                let skip = std::mem::take(&mut s.skip) * s.channels * 4;
                let raw = &mut s.wide.as_mut().ok_or(())?[skip..];
                gain_wide(raw, volume);
                Ok(Some(raw))
            }
        }
    }
    pub fn pump(&mut self, volume: i32) -> Result<bool, ()> {
        let Some(block) = self.output(volume)? else {
            return Ok(false);
        };
        let bytes = i32::try_from(std::mem::size_of_val(block)).map_err(|_| ())?;
        if unsafe { super::pcm(block.as_ptr(), bytes) } == 0 {
            return Err(());
        }
        Ok(true)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sun_audio_extension_metadata_and_seek() {
        let path = std::env::temp_dir().join(format!("wv-sun-{}.SND", std::process::id()));
        let mut file = b".snd".to_vec();
        let tags = b"Title=Tone\nArtist=Studio\0";
        file.extend(
            [24 + tags.len() as u32, 8, 3, 8000, 2]
                .into_iter()
                .flat_map(u32::to_be_bytes),
        );
        file.extend(tags);
        file.extend(
            [100i16, -100, 200, -200]
                .into_iter()
                .flat_map(i16::to_be_bytes),
        );
        std::fs::write(&path, file).unwrap();
        let mut m = Music::open(&path).unwrap();
        assert_eq!(m.name(), Some("AU PCM 16 · Studio · Tone"));
        assert_eq!((m.rate, m.channels(), m.length), (8000, 2, 2. / 8000.));
        assert!(m.seek(1. / 8000.));
        assert_eq!(m.block(50).unwrap().unwrap(), [100, -100]);
        drop(m);
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn wave_seek_volume() {
        let path = std::env::temp_dir().join(format!("wv-{}.wav", std::process::id()));
        let mut bytes = b"RIFF".to_vec();
        bytes.extend(16036u32.to_le_bytes());
        bytes.extend(b"WAVEfmt ");
        bytes.extend(16u32.to_le_bytes());
        bytes.extend([1, 0, 1, 0]);
        for v in [8000u32, 16000] {
            bytes.extend(v.to_le_bytes())
        }
        bytes.extend([2, 0, 16, 0]);
        bytes.extend(b"data");
        bytes.extend(16000u32.to_le_bytes());
        for v in 0..8000i16 {
            bytes.extend(v.to_le_bytes())
        }
        std::fs::write(&path, bytes).unwrap();
        let mut m = Music::open(&path).unwrap();
        assert_eq!(m.channels(), 1);
        assert!(m.block(0).unwrap().unwrap().iter().all(|&v| v == 0));
        assert!(m.seek(0.5));
        assert_eq!(m.block(50).unwrap().unwrap()[0], 2000);
        drop(m);
        std::fs::remove_file(path).unwrap()
    }
}

#[test]
#[ignore = "WV_OGG points to an Ogg Opus fixture"]
fn opus_audio() {
    let path = std::path::PathBuf::from(std::env::var_os("WV_OGG").unwrap());
    let mut m = Music::open(&path).unwrap();
    assert!(matches!(&m.source,Source::Stream(s) if s.opus.is_some()));
    let mut pcm = vec![];
    while let Some(buf) = m.block(100).unwrap() {
        pcm.extend_from_slice(buf);
    }
    eprintln!("opus length={} frames={}", m.length, pcm.len() / m.channels);
    assert!(pcm.iter().any(|v| *v != 0));
    assert!(m.seek(m.length / 2.));
    assert!(m.block(100).unwrap().is_some());
}

#[test]
#[ignore = "Decode WV_INPUT to stereo/mono S16, optional WV_PCM output"]
fn measure_pcm() {
    use std::io::Write;
    let path = std::path::PathBuf::from(std::env::var_os("WV_INPUT").unwrap());
    let mut sink =
        std::env::var_os("WV_PCM").map(|p| std::io::BufWriter::new(File::create_new(p).unwrap()));
    let volume = std::env::var("WV_GAIN").map_or(100, |v| v.parse().unwrap());
    let t = std::time::Instant::now();
    let mut music = Music::open_mode(&path, std::env::var_os("WV_WIDE").is_some()).unwrap();
    let stride = if music.format == Format::Int16 { 2 } else { 4 };
    eprintln!("format={:?}", music.format);
    if let Ok(t) = std::env::var("WV_AT") {
        assert!(music.seek(t.parse().unwrap()))
    }
    let mut count = 0;
    while let Some(bytes) = music.output(volume).unwrap() {
        if let Some(w) = sink.as_mut() {
            w.write_all(bytes).unwrap();
        }
        count += std::hint::black_box(bytes).len() / stride;
    }
    assert!(count > 0);
    eprintln!(
        "samples={} channels={} rate={} ms={:.3}",
        count,
        music.channels(),
        music.rate,
        t.elapsed().as_secs_f64() * 1000.
    );
}
