//! Lossless files are indexed by independently decodable blocks. No
//! complete audio file, decoded or compressed, is retained in memory.
use super::*;
use truehd::process::stream::StreamDecoder;
use truehd::structs::channel::ChannelLabel as Label;

pub(super) enum Coding {
    WavPack(u8),
    Flac(oxideav_flac::metadata::StreamInfo),
    Tta(oxideav_tta::StreamHeader),
    TrueHd(Option<Box<StreamDecoder>>),
}
pub(super) struct Reader {
    coding: Coding,
    target: u64,
    data: Vec<u8>,
    pub(super) wide: bool,
}
impl Reader {
    fn new(coding: Coding, wide: bool) -> Self {
        Self {
            coding,
            wide,
            target: 0,
            data: Vec::new(),
        }
    }
    // The main FLAC decoder predates the 32-bit frame header code.
    // Use a wide residual path for those frames (33-bit stereo side).
    pub(super) fn deep_flac(data: &[u8], rate: u32) -> Option<(Self, u8)> {
        let meta = data.strip_prefix(b"fLaC")?;
        let mut header: [u8; 38] = meta.get(..38)?.try_into().ok()?;
        header[0] |= 128;
        let (chain, _) = oxideav_flac::metadata::parse_metadata_chain(&header).ok()?;
        let info = chain.stream_info()?.clone();
        if info.sample_rate != rate
            || !(1..=2).contains(&info.channels)
            || info.bits_per_sample <= 24
        {
            return None;
        }
        let channels = info.channels;
        Some((Self::new(Coding::Flac(info), false), channels))
    }
    pub(super) fn truehd() -> Self {
        Self::new(Coding::TrueHd(None), false)
    }
    pub(super) fn surround(&self) -> bool {
        matches!(self.coding, Coding::TrueHd(_))
    }
    pub(super) fn seek(&mut self, idx: &Index, t: f64) -> usize {
        self.target = (t * idx.scale as f64).round() as u64;
        let mut i = idx.near(t);
        if let Coding::TrueHd(state) = &mut self.coding {
            *state = None;
            while i > 0 && !idx.entries[i].key {
                i -= 1
            }
        }
        i
    }
    pub(super) fn read(
        &mut self,
        file: &mut File,
        idx: &Index,
        next: &mut usize,
        ch: u8,
        buf: &mut Vec<u8>,
        pts: &mut f64,
    ) -> Option<i32> {
        while let Some(e) = idx.entries.get(*next) {
            if e.size as usize > MAX_META {
                return None;
            }
            let n = idx
                .entries
                .get(*next + 1)
                .map_or(idx.end, |e| e.tick)
                .checked_sub(e.tick)?;
            if n == 0 || n > 1_048_576 {
                return None;
            }
            *next += 1;
            self.data.resize(e.size as usize, 0);
            at(file, e.offset, &mut self.data)?;
            if !idx.truehd_units.is_empty() {
                let step = samples(idx.scale)? as u64;
                if e.tick % step != 0 || n % step != 0 {
                    return None;
                }
                let base = (e.tick / step) as usize;
                let mut end = 0;
                for &packet in idx.truehd_units.get(base..base + (n / step) as usize)? {
                    let from = (packet >> 13) as usize;
                    let len = (packet & 8191) as usize + 1;
                    if from < end || from + len > self.data.len() {
                        return None;
                    }
                    self.data.copy_within(from..from + len, end);
                    end += len;
                }
                self.data.truncate(end);
            }
            let skip = self.target.saturating_sub(e.tick).min(n) as usize;
            buf.clear();
            match &mut self.coding {
                Coding::TrueHd(state) => {
                    if state.is_none() {
                        // A 2-channel core may carry only FL/FR while the
                        // dialogue lives in the centre of a higher presentation.
                        let presentation = if ch == 6 { 1 } else { 2 };
                        *state = Some(Box::new(
                            StreamDecoder::for_presentation(presentation).ok()?,
                        ));
                    }
                    let frames = state.as_mut()?.push_bytes(&self.data).ok()?;
                    let mut count = 0;
                    for frame in &frames {
                        let d = frame.presentations.iter().next()?.decoded;
                        if d.sampling_frequency != idx.scale
                            || d.channel_count == 0
                            || d.channel_count > 16
                        {
                            return None;
                        }
                        let mut map = [None; 8];
                        for (i, channel) in
                            d.channel_labels.iter().take(d.channel_count).enumerate()
                        {
                            let k = match channel {
                                Label::L => 0,
                                Label::R => 1,
                                Label::C => 2,
                                Label::LFE => 3,
                                Label::Ls => {
                                    if ch == 6 {
                                        4
                                    } else {
                                        6
                                    }
                                }
                                Label::Rs => {
                                    if ch == 6 {
                                        5
                                    } else {
                                        7
                                    }
                                }
                                Label::Lb => 4,
                                Label::Rb => 5,
                                _ => continue,
                            };
                            map[k] = Some(i);
                        }
                        if d.channel_count == 1 && ch == 2 {
                            map[0] = Some(0);
                            map[1] = Some(0)
                        }
                        if ch == 2 && (map[0].is_none() || map[1].is_none()) {
                            return None;
                        }
                        if !map.iter().any(Option::is_some) {
                            return None;
                        }
                        for row in d.pcm_data.get(..d.sample_length)? {
                            count += 1;
                            if count <= skip {
                                continue;
                            }
                            for (side, channel) in map[..ch as usize].iter().enumerate() {
                                let s = |c: usize| map[c].map_or(0, |i| row[i] as i64);
                                let sample = if ch == 2 && d.channel_count > 2 {
                                    let weight = 32768
                                        + 23170
                                            * (i64::from(map[2].is_some())
                                                + i64::from(map[4 + side].is_some())
                                                + i64::from(map[6 + side].is_some()));
                                    ((32768 * s(side) + 23170 * (s(2) + s(4 + side) + s(6 + side)))
                                        / weight) as i32
                                } else {
                                    channel.map_or(0, |k| row[k])
                                };
                                if self.wide {
                                    buf.extend_from_slice(&(sample << 8).to_le_bytes())
                                } else {
                                    buf.extend_from_slice(&((sample >> 8) as i16).to_le_bytes())
                                }
                            }
                        }
                    }
                    if count != n as usize {
                        return None;
                    }
                }
                Coding::Flac(info) => {
                    if e.size > 1 << 20 {
                        return None;
                    }
                    let decoded =
                        oxideav_flac::decoder::decode_frame_channels(&self.data, info).ok()?;
                    if decoded.channels.len() != ch as usize
                        || decoded.frame_byte_len != self.data.len()
                        || decoded.bits_per_sample != info.bits_per_sample as u32
                        || decoded.channels.iter().any(|c| c.len() != n as usize)
                    {
                        return None;
                    }
                    for i in skip..n as usize {
                        for plane in &decoded.channels {
                            let value = (plane[i] >> (info.bits_per_sample - 16)) as i16;
                            buf.extend_from_slice(&value.to_le_bytes());
                        }
                    }
                }
                coding => {
                    let (samples, bits) = match coding {
                        Coding::WavPack(bits) => {
                            let (block, _) = oxideav_wavpack::parse_block(&self.data).ok()?;
                            (block.decode_samples().ok()?, *bits)
                        }
                        Coding::Tta(header) => {
                            let desc = oxideav_tta::FrameDescriptor {
                                file_offset: e.offset,
                                disk_size: e.size,
                                sample_count: n as u32,
                                is_last: *next == idx.entries.len(),
                            };
                            (
                                oxideav_tta::decode_frame(header, &desc, &self.data).ok()?,
                                header.bits_per_sample as u8,
                            )
                        }
                        _ => return None,
                    };
                    if samples.len() != n as usize * ch as usize {
                        return None;
                    }
                    for &s in &samples[skip * ch as usize..] {
                        let value = s << (32 - bits);
                        if self.wide {
                            buf.extend_from_slice(&value.to_le_bytes())
                        } else {
                            buf.extend_from_slice(&((value >> 16) as i16).to_le_bytes())
                        }
                    }
                }
            }
            if skip < n as usize {
                *pts = idx.seconds(e.tick + skip as u64);
                return Some(1);
            }
        }
        Some(0)
    }
}
pub(super) fn samples(rate: u32) -> Option<u32> {
    match rate {
        44100 | 48000 => Some(40),
        88200 | 96000 => Some(80),
        176400 | 192000 => Some(160),
        _ => None,
    }
}
fn wv(f: &mut File, len: u64, high: bool) -> Option<AudioSpec> {
    let mut idx = Index::default();
    let mut pos = 0;
    let mut shape = None;
    while pos + 32 <= len {
        let mut data = [0; 32];
        at(f, pos, &mut data)?;
        if data.starts_with(b"APETAGEX") || data.starts_with(b"TAG") {
            break;
        }
        let (b, _) = oxideav_wavpack::parse_block_header(&data).ok()?;
        let size = b.ck_size.checked_add(8)?;
        if size as usize > MAX_META || b.block_samples > 1_048_576 || pos + size as u64 > len {
            return None;
        }
        if b.block_samples != 0 {
            let k = b.flags;
            if k.float_data
                || k.is_dsd()
                || !k.is_standalone_block()
                || b.block_index as u64 != idx.end
            {
                return None;
            }
            let spec = (
                k.standard_sample_rate()?,
                k.channels_in_block(),
                8 * k.bytes_per_sample(),
            );
            if shape.replace(spec).is_some_and(|p| p != spec) {
                return None;
            }
            idx.add(pos, size, b.block_samples, true)?;
        }
        pos += size as u64;
    }
    let (rate, ch, bits) = shape?;
    idx.scale = rate;
    Some((
        idx,
        ch,
        Sound::Lossless(Reader::new(Coding::WavPack(bits), high && bits > 16)),
    ))
}
fn tta(f: &mut File, len: u64, high: bool) -> Option<AudioSpec> {
    let mut head = [0; 22];
    at(f, 0, &mut head)?;
    if &head[..4] != b"TTA1" {
        return None;
    }
    let hz = u32::from_le_bytes(head[10..14].try_into().ok()?);
    if !(8000..=192000).contains(&hz) {
        return None;
    }
    let count = u32::from_le_bytes(head[14..18].try_into().ok()?).div_ceil(hz * 256 / 245);
    if count as usize > MAX_INDEX {
        return None;
    }
    let data = region(f, 0, 26 + 4 * count as u64)?;
    let dec = oxideav_tta::Decoder::new(&data).ok()?;
    let h = dec.header;
    if !dec.seek_table_crc_ok || !(1..=2).contains(&h.channels) {
        return None;
    }
    let mut idx = Index {
        scale: hz,
        ..Default::default()
    };
    for e in dec.frames {
        if e.file_offset + e.disk_size as u64 > len || e.disk_size as usize > MAX_META {
            return None;
        }
        idx.add(e.file_offset, e.disk_size, e.sample_count, true)?;
    }
    Some((
        idx,
        h.channels as u8,
        Sound::Lossless(Reader::new(Coding::Tta(h), high && h.bits_per_sample > 16)),
    ))
}
fn stream(f: &mut File, len: u64, kind: Option<ac3::Codec>, high: bool) -> Option<AudioSpec> {
    let mut src = std::io::BufReader::with_capacity(128 * 1024, f);
    let mut idx = Index::default();
    let mut pos = 0;
    let mut head = [0; 24];
    while pos < len {
        let n = head.len().min((len - pos) as usize);
        src.read_exact(&mut head[..n]).ok()?;
        let (bytes, hz, count, key) = if let Some(k) = kind {
            if k == ac3::Codec::Enhanced && n >= 6 && head[..2] == [11, 119] && head[2] >> 6 == 1 {
                let size = 2 * (1 + (u16::from_be_bytes([head[2], head[3]]) & 2047) as u32);
                let previous = idx.entries.last_mut()?;
                if size < 6 || previous.size + size > 131072 || pos + size as u64 > len {
                    return None;
                }
                previous.size += size;
                src.seek_relative(size as i64 - n as i64).ok()?;
                pos += size as u64;
                continue;
            }
            let (size, rate, n) = k.header(&head[..n])?;
            (size, rate, n, true)
        } else {
            if n < 9 {
                return None;
            }
            let key = head[4..8] == [248, 114, 111, 186];
            let rate = if key {
                match head[8] >> 4 {
                    0 => 48000,
                    1 => 96000,
                    2 => 192000,
                    8 => 44100,
                    9 => 88200,
                    10 => 176400,
                    _ => return None,
                }
            } else {
                idx.scale
            };
            (
                ((u16::from_be_bytes([head[0], head[1]]) & 4095) as u32) * 2,
                rate,
                samples(rate)?,
                key,
            )
        };
        if bytes < 8 || pos + bytes as u64 > len || idx.scale != 0 && idx.scale != hz {
            return None;
        }
        idx.scale = hz;
        // Group dependent E-AC-3 substreams with their independent frame.
        // Coalesce the small TrueHD access units up to the next restart.
        if !key && kind.is_none() && idx.entries.last()?.size < 1 << 16 {
            idx.entries.last_mut()?.size += bytes;
            idx.end += count as u64;
        } else {
            idx.add(pos, bytes, count, key)?;
        }
        src.seek_relative(bytes as i64 - n as i64).ok()?;
        pos += bytes as u64;
    }
    let coding = match kind {
        Some(k) => Sound::Dolby(ac3::AudioDecoder::new(k, 0)),
        None => Sound::Lossless(Reader::new(Coding::TrueHd(None), high)),
    };
    Some((idx, 2, coding))
}
pub(crate) struct FileAudio {
    track: Track,
    pub(crate) wide: bool,
    pub(crate) rate: u32,
    pub(crate) length: f64,
    pub(crate) channels: u8,
}
impl FileAudio {
    pub(crate) fn open(path: &Path, high: bool) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        if !matches!(
            ext.as_str(),
            "wv" | "tta" | "ac4" | "ac3" | "eac3" | "ec3" | "dts" | "thd" | "truehd"
        ) {
            return None;
        }
        let mut file = File::open(path).ok()?;
        let len = file.metadata().ok()?.len();
        let (index, channels, coding) = attempt(|| match ext.as_str() {
            "wv" => wv(&mut file, len, high),
            "tta" => tta(&mut file, len, high),
            "ac4" => ac4::parse(&mut file, len),
            "ac3" => stream(&mut file, len, Some(ac3::Codec::Ac3), high),
            "eac3" | "ec3" => stream(&mut file, len, Some(ac3::Codec::Enhanced), high),
            "dts" => stream(&mut file, len, Some(ac3::Codec::Dts), high),
            "thd" | "truehd" => stream(&mut file, len, None, high),
            _ => None,
        })?;
        if index.entries.is_empty() || !(8000..=192000).contains(&index.scale) {
            return None;
        }
        let wide = matches!(&coding,Sound::Lossless(r) if r.wide);
        let rate = index.scale;
        let track = Track::Audio(Audio {
            file,
            index,
            next: 0,
            skip: 0,
            channels,
            coding,
            buf: vec![],
        });
        Some(Self {
            wide,
            rate,
            channels,
            length: track.duration(),
            track,
        })
    }
    pub(crate) fn name(&self) -> Option<&'static str> {
        self.track.name()
    }
    pub(crate) fn configure(&mut self, channels: u8) {
        if let Track::Audio(a) = &mut self.track {
            a.set_output(channels);
            self.channels = a.channels;
        }
    }
    pub(crate) fn seek(&mut self, t: f64) -> bool {
        self.track.seek(t);
        true
    }
    pub(crate) fn output(&mut self, volume: i32) -> Result<Option<&[u8]>, ()> {
        match self.track.read(&mut 0.) {
            0 => Ok(None),
            1 => {
                let Track::Audio(a) = &mut self.track else {
                    return Err(());
                };
                if self.wide {
                    crate::music::gain_wide(&mut a.buf, volume);
                    Ok(Some(&a.buf))
                } else {
                    Ok(Some(a.samples(volume)))
                }
            }
            _ => Err(()),
        }
    }
}
