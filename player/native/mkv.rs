// Seekable Matroska / WebM. Only offsets are retained, not the compressed payloads.
// Every child element is constrained to the enclosing element and the file size.
use super::*;
use std::io::BufReader;
// Grow large tables in predictable increments. Charge actual retained
// capacity across all tracks, including laces and TrueHD sub-packets.
fn room<T>(rows: &mut Vec<T>, used: &mut usize) -> Option<()> {
    if rows.len() == rows.capacity() {
        let width = std::mem::size_of::<T>();
        let extra = rows
            .len()
            .clamp(64, 65536)
            .min(INDEX_BYTES.checked_sub(*used)? / width);
        if extra == 0 {
            return None;
        }
        let old = rows.capacity();
        rows.try_reserve_exact(extra).ok()?;
        *used += (rows.capacity() - old) * width;
        if *used > INDEX_BYTES {
            return None;
        }
    }
    Some(())
}

// At 48 kHz TrueHD has 1200 access units/s. Keep full seek positions
// for restarts. Read small groups together, stripping EBML and any other
// interleaved bytes before passing the units to the audio decoder.
fn truehd_packet(
    a: &mut Index,
    used: &mut usize,
    offset: u64,
    size: u32,
    samples: u32,
    key: bool,
) -> Option<()> {
    if !(8..=8192).contains(&size) {
        return None;
    }
    room(&mut a.truehd_units, used)?;
    let mut delta = 0;
    if let Some(previous) = a.entries.last_mut().filter(|_| !key) {
        let dist = offset.checked_sub(previous.offset)?;
        let gap = dist.checked_sub(previous.size as u64)?;
        if gap <= 2048
            && dist + u64::from(size) <= 131072
            && a.end.checked_sub(previous.tick)? < 32 * u64::from(samples)
        {
            delta = dist as u32;
            previous.size = delta + size;
            a.end = a.end.checked_add(u64::from(samples))?;
        }
    }
    if delta == 0 {
        room(&mut a.entries, used)?;
        a.add_bounded(
            offset,
            size,
            samples,
            key,
            INDEX_BYTES / std::mem::size_of::<Entry>(),
        )?;
    }
    a.truehd_units.push((delta << 13) | (size - 1));
    Some(())
}

// Track the logical offset locally. BufReader::stream_position would
// query the OS several times per block, even for bytes already buffered.
struct Reader<'a> {
    inner: BufReader<&'a mut File>,
    pos: u64,
}
impl<'a> Reader<'a> {
    fn new(file: &'a mut File) -> Option<Self> {
        let pos = file.stream_position().ok()?;
        Some(Self {
            // Avoid thousands of small, interleaved physical reads on
            // rotating drives when the indexer runs alongside playback.
            inner: BufReader::with_capacity(
                if file.metadata().ok()?.len() > 32 << 20 {
                    2 << 20
                } else {
                    128 << 10
                },
                file,
            ),
            pos,
        })
    }
}
impl Read for Reader<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(bytes)?;
        self.pos += n as u64;
        Ok(n)
    }
}
#[derive(Clone, Copy)]
struct Element {
    id: u64,
    start: u64,
    end: u64,
}
fn byte(f: &mut impl Read) -> Option<u8> {
    let mut b = [0];
    f.read_exact(&mut b).ok()?;
    Some(b[0])
}
fn vint(f: &mut impl Read, id: bool) -> Option<(u64, u32)> {
    let first = byte(f)?;
    let n = first.leading_zeros() + 1;
    if n > 8 || id && n > 4 {
        return None;
    }
    let mut v = if id {
        first
    } else {
        first & (0xffu16 >> n) as u8
    } as u64;
    for _ in 1..n {
        v = (v << 8) | byte(f)? as u64
    }
    Some((v, n))
}
fn jump(f: &mut Reader, pos: u64) -> Option<()> {
    if f.pos != pos {
        let distance = i64::try_from(i128::from(pos) - i128::from(f.pos)).ok()?;
        f.inner.seek_relative(distance).ok()?;
        f.pos = pos;
    }
    Some(())
}
fn element(f: &mut Reader, pos: u64, end: u64) -> Option<Element> {
    jump(f, pos)?;
    let id = vint(f, true)?.0;
    let (len, n) = vint(f, false)?;
    let start = f.pos;
    let stop = if len == (1u64 << (n * 7)) - 1 && matches!(id, 0x18538067 | 0x1f43b675) {
        end
    } else {
        start.checked_add(len)?
    };
    (stop <= end && start <= stop).then_some(Element {
        id,
        start,
        end: stop,
    })
}
impl Element {
    fn each(
        self,
        f: &mut Reader,
        mut call: impl FnMut(&mut Reader, Element) -> Option<()>,
    ) -> Option<()> {
        let mut pos = self.start;
        let mut count = 0;
        while pos < self.end {
            count += 1;
            if count > 2 * MAX_INDEX {
                return None;
            }
            let e = element(f, pos, self.end)?;
            pos = e.end;
            call(f, e)?;
        }
        Some(())
    }
    fn bytes(self, f: &mut Reader, limit: u64) -> Option<Vec<u8>> {
        let len = self.end - self.start;
        if len > limit {
            return None;
        }
        jump(f, self.start)?;
        let mut b = vec![0; len as usize];
        f.read_exact(&mut b).ok()?;
        Some(b)
    }
    fn uint(self, f: &mut Reader) -> Option<u64> {
        let n = usize::try_from(self.end - self.start).ok()?;
        let mut buf = [0u8; 8];
        if n > 8 {
            return None;
        }
        jump(f, self.start)?;
        f.read_exact(&mut buf[8 - n..]).ok()?;
        Some(u64::from_be_bytes(buf))
    }
    fn float(self, f: &mut Reader) -> Option<f64> {
        let n = self.uint(f)?;
        match self.end - self.start {
            4 => Some(f32::from_bits(n as u32) as f64),
            8 => Some(f64::from_bits(n)),
            _ => None,
        }
    }
}
#[derive(Default, Clone)]
struct TrackInfo {
    num: u64,
    lang: String,
    name: String,
    codec: Vec<u8>,
    private: Vec<u8>,
    w: i32,
    h: i32,
    dw: i32,
    dh: i32,
    rate: u32,
    channels: u64,
    bits: u64,
    duration: u64,
    delay: u64,
    encoded: bool,
    joc: bool,
    vorbis: Option<Box<[u16; 256]>>,
    prev_block: u32,
}
fn track(f: &mut Reader, e: Element) -> Option<TrackInfo> {
    let mut t = TrackInfo {
        lang: "eng".into(),
        channels: 1,
        ..Default::default()
    };
    e.each(f, |f, x| {
        match x.id {
            0x22b59c | 0x22b59d => {
                t.lang = String::from_utf8_lossy(&x.bytes(f, 128).unwrap_or_default()).into_owned()
            }
            0x536e => {
                t.name = String::from_utf8_lossy(&x.bytes(f, 1024).unwrap_or_default()).into_owned()
            }
            0xd7 => t.num = x.uint(f)?,
            0x86 => t.codec = x.bytes(f, 128)?,
            0x63a2 => t.private = x.bytes(f, 1 << 20)?,
            0x23e383 => t.duration = x.uint(f)?,
            0x56aa => t.delay = x.uint(f)?,
            0x6d80 => t.encoded = true,
            0xe0 | 0xe1 => x.each(f, |f, y| {
                match y.id {
                    0xb0 => t.w = y.uint(f)?.try_into().ok()?,
                    0xba => t.h = y.uint(f)?.try_into().ok()?,
                    0x54b0 => t.dw = y.uint(f)?.try_into().ok()?,
                    0x54ba => t.dh = y.uint(f)?.try_into().ok()?,
                    0x9f => t.channels = y.uint(f)?,
                    0x6264 => t.bits = y.uint(f)?,
                    0xb5 => t.rate = y.float(f)? as u32,
                    _ => {}
                }
                Some(())
            })?,
            _ => {}
        }
        Some(())
    })?;
    Some(t)
}
// Matroska lacing: fixed size, Xiph and EBML delta sizes.
fn sizes(f: &mut Reader, end: u64, lace: u8) -> Option<Vec<u32>> {
    let count = if lace == 0 { 1 } else { byte(f)? as usize + 1 };
    let mut sizes = Vec::with_capacity(count);
    let mut sum = 0u64;
    for i in 0..count - 1 {
        let n = match lace {
            1 => {
                let mut n = 0;
                loop {
                    if f.pos >= end || n > MAX_PACKET {
                        return None;
                    }
                    let b = byte(f)?;
                    n += b as usize;
                    if b != 255 {
                        break;
                    }
                }
                n as u64
            }
            2 => {
                let len = end.checked_sub(f.pos)?;
                if len % count as u64 != 0 {
                    return None;
                }
                len / count as u64
            }
            3 => {
                let (v, b) = vint(f, false)?;
                if i == 0 {
                    v
                } else {
                    (sizes[i - 1] as u64 + v).checked_sub((1u64 << (7 * b - 1)) - 1)?
                }
            }
            _ => return None,
        };
        if n == 0 || n > MAX_PACKET as u64 {
            return None;
        }
        sum += n;
        sizes.push(n as u32)
    }
    let last = end.checked_sub(f.pos)?.checked_sub(sum)?;
    if last == 0 || last > MAX_PACKET as u64 {
        return None;
    }
    sizes.push(last as u32);
    Some(sizes)
}
fn opus_duration(f: &mut Reader, pos: u64, size: u32) -> Option<u32> {
    jump(f, pos)?;
    let toc = byte(f)?;
    let config = toc >> 3;
    let samples = match config {
        0..=11 => [480, 960, 1920, 2880][(config % 4) as usize],
        12..=15 => 480 << (config % 2),
        _ => 120 << (config % 4),
    };
    let frames = match toc & 3 {
        0 => 1,
        3 if size >= 2 => (byte(f)? & 63) as u32,
        3 => return None,
        _ => 2,
    };
    let total = samples * frames;
    (total > 0 && total <= 5760).then_some(total)
}
// The last FLAC packet often has a shorter block size. Derive the exact
// sample count from each frame instead of rounding Matroska timestamps.
fn flac_duration(f: &mut Reader, pos: u64, size: u32) -> Option<u32> {
    if !(6..=1 << 20).contains(&size) {
        return None;
    }
    jump(f, pos)?;
    let mut bytes = [0u8; 13];
    let n = bytes.len().min(size as usize);
    f.read_exact(&mut bytes[..n]).ok()?;
    let h = &bytes[..n];
    if h[0] != 255 || h[1] & 254 != 248 {
        return None;
    }
    match h[2] >> 4 {
        0 => None,
        1 => Some(192),
        code @ 2..=5 => Some(576 << (code - 2)),
        code @ 6..=7 => {
            let len = match h[4].leading_ones() {
                0 => 1,
                n @ 2..=7 => n as usize,
                _ => return None,
            };
            let p = 4 + len;
            if code == 6 {
                Some(*h.get(p)? as u32 + 1)
            } else {
                Some(u16::from_be_bytes(h.get(p..p + 2)?.try_into().ok()?) as u32 + 1)
            }
        }
        code => Some(256 << (code - 8)),
    }
}
#[derive(Default, Clone)]
struct Demux {
    declared_audio: bool,
    video: TrackInfo,
    sounds: Vec<(TrackInfo, Index, u64)>,
    subs: Vec<(TrackInfo, Vec<(u64, u64, Vec<u8>)>)>,
    text_bytes: usize,
    index_bytes: usize,
    v: Index,

    scale: u64,
}
impl Demux {
    fn block(
        &mut self,
        f: &mut Reader,
        e: Element,
        base: u64,
        key: Option<bool>,
        padding: u64,
        duration: u64,
    ) -> Option<()> {
        jump(f, e.start)?;
        let track = vint(f, false)?.0;
        if track == 0
            || track != self.video.num
                && !self.sounds.iter().any(|t| t.0.num == track)
                && !self.subs.iter().any(|t| t.0.num == track)
        {
            return Some(());
        }
        let rel = i16::from_be_bytes([byte(f)?, byte(f)?]);
        let flags = byte(f)?;
        let key = key.unwrap_or(flags & 128 != 0);
        // The common SimpleBlock has a single packet. Avoid allocating
        // a Vec per audio/video packet during progressive indexing.
        let lace = (flags >> 1) & 3;
        let single;
        let laced;
        let packets: &[u32] = if lace == 0 {
            let len = e.end.checked_sub(f.pos)?;
            if !(1..=MAX_PACKET as u64).contains(&len) {
                return None;
            }
            single = [len as u32];
            &single
        } else {
            laced = sizes(f, e.end, lace)?;
            &laced
        };
        let mut offset = f.pos;
        let ts = base
            .checked_add_signed(i64::from(rel))
            .unwrap_or(0)
            .checked_mul(self.scale)?;
        for (j, &size) in packets.iter().enumerate() {
            if track == self.video.num {
                room(&mut self.v.entries, &mut self.index_bytes)?;
                if j > 0 && self.video.duration == 0 {
                    return None;
                }
                let tick = ts.checked_add(self.video.duration.checked_mul(j as u64)?)? / 1000;
                self.v.entries.push(Entry {
                    tick,
                    offset,
                    size,
                    key: key && j == 0,
                });
            } else if let Some((t, a, trim)) = self.sounds.iter_mut().find(|t| t.0.num == track) {
                if t.encoded {
                    break;
                }
                let dur = match t.codec.as_slice() {
                    b"A_AC3" => (128..=3840).contains(&size).then_some(1536),
                    b"A_VORBIS" => (|| {
                        jump(f, offset)?;
                        let n = t.vorbis.as_ref()?[byte(f)? as usize] as u32;
                        if n == 0 {
                            return None;
                        }
                        let prev = std::mem::replace(&mut t.prev_block, n);
                        if prev == 0 {
                            room(&mut a.entries, &mut self.index_bytes)?;
                            a.entries.push(Entry {
                                offset,
                                size,
                                tick: 0,
                                key: true,
                            });
                            Some(0)
                        } else {
                            Some((n + prev) / 4)
                        }
                    })(),
                    b"A_TRUEHD" => lossless::samples(t.rate),
                    b"A_EAC3" | b"A_DTS" => (|| {
                        let kind = if t.codec == b"A_EAC3" {
                            ac3::Codec::Enhanced
                        } else {
                            ac3::Codec::Dts
                        };
                        if !(6..=131072).contains(&size) {
                            return None;
                        }
                        let mut bytes = [0; 24];
                        let n = bytes.len().min(size as usize);
                        jump(f, offset)?;
                        f.read_exact(&mut bytes[..n]).ok()?;
                        let (len, rate, duration) = kind.header(&bytes[..n])?;
                        if a.entries.is_empty() && kind == ac3::Codec::Enhanced {
                            jump(f, offset)?;
                            let mut b = vec![0; len as usize];
                            if len > size {
                                return None;
                            }
                            f.read_exact(&mut b).ok()?;
                            t.joc = ac3::signals_joc(&b);
                        }
                        (rate == t.rate && (len <= size)).then_some(duration)
                    })(),
                    b"A_OPUS" => Some(opus_duration(f, offset, size)?),
                    b"A_FLAC" => flac_duration(f, offset, size),
                    b"A_MPEG/L1" => Some(384),
                    b"A_MPEG/L3" if t.rate < 32000 => Some(576),
                    b"A_MPEG/L2" | b"A_MPEG/L3" => Some(1152),
                    b"A_PCM/INT/LIT" | b"A_PCM/INT/BIG" | b"A_PCM/FLOAT/IEEE" => {
                        let stride = t.channels as u32 * (t.bits / 8) as u32;
                        (size % stride == 0).then_some(size / stride)
                    }
                    _ => Some(1024),
                };
                if dur == Some(0) && t.codec == b"A_VORBIS" {
                    offset += size as u64;
                    continue;
                }
                let Some(dur) = dur.filter(|v| *v > 0) else {
                    // An invalid optional sound track must not hide the video.
                    t.encoded = true;
                    break;
                };
                if t.codec == b"A_TRUEHD" {
                    if !(8..=8192).contains(&size) {
                        t.encoded = true;
                        break;
                    }
                    truehd_packet(a, &mut self.index_bytes, offset, size, dur, key && j == 0)?;
                } else {
                    room(&mut a.entries, &mut self.index_bytes)?;
                    a.add_bounded(
                        offset,
                        size,
                        dur,
                        true,
                        INDEX_BYTES / std::mem::size_of::<Entry>(),
                    )?;
                }
                *trim = padding;
            } else if let Some((_, cues)) = self.subs.iter_mut().find(|t| t.0.num == track) {
                if j == 0
                    && size <= 65536
                    && self.text_bytes + size as usize <= 8 * 1024 * 1024
                    && cues.len() < 30000
                {
                    self.text_bytes += size as usize;
                    jump(f, offset)?;
                    let mut bytes = vec![0; size as usize];
                    f.read_exact(&mut bytes).ok()?;
                    cues.push((
                        ts / 1_000_000,
                        duration.saturating_mul(self.scale) / 1_000_000,
                        bytes,
                    ));
                }
            }
            offset += size as u64;
        }
        Some(())
    }
    fn cluster(&mut self, f: &mut Reader, e: Element) -> Option<()> {
        let mut base = 0;
        e.each(f, |f, x| {
            match x.id {
                0xe7 => base = x.uint(f)?,
                0xa3 => self.block(f, x, base, None, 0, 0)?,
                0xa0 => {
                    let mut block = None;
                    let mut key = true;
                    let mut padding = 0;
                    let mut duration = 0;
                    x.each(f, |f, b| {
                        match b.id {
                            0x9b => duration = b.uint(f)?,
                            0xa1 => block = Some(b),
                            0xfb => key = false,
                            0x75a2 => {
                                padding = b.uint(f)?;
                                if padding > 1_000_000_000 {
                                    return None;
                                }
                            }
                            _ => {}
                        }
                        Some(())
                    })?;
                    self.block(f, block?, base, Some(key), padding, duration)?
                }
                _ => {}
            }
            Some(())
        })
    }
}
pub(super) fn parse(file: &mut File, len: u64) -> Option<Layout> {
    scan(file, len, false, |_, _| Some(()))
}
// Further checkpoints grow geometrically. A slow drive can deliver
// minutes of video well before the last cluster of a large remux.
fn next_prefix(tick: u64) -> u64 {
    tick.saturating_mul(6)
}
// Walk clusters in file order. For long local files hand a playable
// prefix to the display thread while the same reader builds the full index.
pub(super) fn scan(
    file: &mut File,
    len: u64,
    incremental: bool,
    mut progress: impl FnMut(Option<Layout>, f64) -> Option<()>,
) -> Option<Layout> {
    let mut f = Reader::new(file)?;
    let root = Element {
        id: 0,
        start: 0,
        end: len,
    };
    let mut seg = None;
    root.each(&mut f, |_, x| {
        if x.id == 0x18538067 {
            seg = Some(x)
        }
        Some(())
    })?;
    let mut d = Demux {
        scale: 1_000_000,
        ..Default::default()
    };
    let mut clusters = vec![];
    let mut duration = 0.;
    let mut next = 6_000_000u64;
    let mut last_copy = None::<std::time::Instant>;
    let mut count = 0;
    seg?.each(&mut f, |f, e| {
        match e.id {
            0x1549a966 => e.each(f, |f, x| {
                if x.id == 0x4489 {
                    duration = x.float(f).unwrap_or(0.);
                }
                if x.id == 0x2ad7b1 {
                    d.scale = x.uint(f)?
                }
                Some(())
            })?,
            0x1654ae6b => e.each(f, |f, x| {
                if x.id == 0xae {
                    let t = track(f, x)?;
                    d.declared_audio |= t.codec.starts_with(b"A_");
                    if t.encoded || t.num == 0 {
                        return Some(());
                    }
                    match t.codec.as_slice() {
                        b"V_AV1" | b"V_VP9" | b"V_VP8" | b"V_MPEG1" | b"V_MPEG2"
                        | b"V_MPEG4/ISO/ASP" | b"V_MPEG4/ISO/SP" | b"V_MJPEG" | b"V_FFV1"
                        | b"V_MS/VFW/FOURCC" | b"V_PRORES" | b"V_MPEGH/ISO/HEVC"
                        | b"V_MPEG4/ISO/AVC"
                            if d.video.num == 0 =>
                        {
                            d.video = t
                        }
                        b"A_PCM/INT/LIT" | b"A_PCM/INT/BIG" | b"A_PCM/FLOAT/IEEE"
                            if packed::Kind::new(
                                t.bits,
                                t.codec == b"A_PCM/INT/BIG",
                                t.codec == b"A_PCM/FLOAT/IEEE",
                            )
                            .is_some()
                                && (1..=2).contains(&t.channels)
                                && d.sounds.len() < 24 =>
                        {
                            d.sounds.push((t, Index::default(), 0))
                        }
                        b"A_VORBIS" if d.sounds.len() < 24 => {
                            let mut t = t;
                            t.vorbis = attempt(|| {
                                packet_audio::DecoderState::vorbis_blocks(
                                    &t.private, t.rate, t.channels,
                                )
                            });
                            if t.vorbis.is_some() {
                                d.sounds.push((t, Index::default(), 0))
                            }
                        }
                        b"A_OPUS" | b"A_AAC" | b"A_FLAC" | b"A_AC3" | b"A_EAC3" | b"A_TRUEHD"
                        | b"A_DTS" | b"A_MPEG/L1" | b"A_MPEG/L2" | b"A_MPEG/L3"
                            if d.sounds.len() < 24 =>
                        {
                            d.sounds.push((t, Index::default(), 0))
                        }
                        b"S_TEXT/UTF8"
                        | b"S_TEXT/ASS"
                        | b"S_TEXT/SSA"
                        | b"S_TEXT/WEBVTT"
                        | b"D_WEBVTT/SUBTITLES"
                        | b"D_WEBVTT/CAPTIONS"
                            if d.subs.len() < 24 =>
                        {
                            d.subs.push((t, vec![]))
                        }
                        _ => {}
                    }
                }
                Some(())
            })?,
            0x1f43b675 => {
                count += 1;
                if count > MAX_INDEX {
                    return None;
                }
                if d.video.num == 0 || !clusters.is_empty() || duration <= 0. || d.scale == 0 {
                    clusters.push(e);
                } else {
                    d.cluster(f, e)?;
                    let total = duration * d.scale as f64 / 1e9;
                    let tick = d.v.entries.last().map_or(0, |x| x.tick);
                    if incremental
                        && (60.0..=360000.).contains(&total)
                        && tick >= next
                        && last_copy.is_none_or(|start| start.elapsed().as_millis() >= 1000)
                        && tick as f64 / 1e6 < total * 0.8
                        && d.index_bytes <= INDEX_BYTES / 2
                        && d.sounds
                            .iter()
                            .all(|(t, a, _)| t.encoded || !a.entries.is_empty())
                    {
                        next = next_prefix(tick);
                        last_copy = Some(std::time::Instant::now());
                        if let Some(layout) = finish(d.clone()) {
                            progress(Some(layout), total)?;
                        }
                    } else {
                        progress(None, e.end as f64 / len as f64)?;
                    }
                }
            }
            _ => {}
        }
        Some(())
    })?;
    if d.video.num == 0 || d.scale == 0 || d.scale > 1_000_000_000 {
        return None;
    }
    for c in clusters {
        d.cluster(&mut f, c)?
    }
    finish(d)
}
fn finish(d: Demux) -> Option<Layout> {
    let mut d = d;
    let t = d.video;
    let format = match t.codec.as_slice() {
        b"V_VP8" => extra::format("vp8", &[])?,
        b"V_MPEG1" => extra::format("mpeg1video", &t.private)?,
        b"V_MPEG2" => extra::format("mpeg2video", &t.private)?,
        b"V_MPEG4/ISO/ASP" | b"V_MPEG4/ISO/SP" => extra::format("mpeg4video", &t.private)?,
        b"V_MJPEG" => Format::Jpeg,
        b"V_FFV1" => extra::format("ffv1", &t.private)?,
        b"V_MS/VFW/FOURCC" => extra::fourcc(t.private.get(16..20)?, t.private.get(40..)?)?,
        b"V_PRORES" => extra::format("prores", &t.private)?,
        b"V_AV1" => Format::Web(web::Codec::Av1),
        b"V_VP9" => Format::Web(web::Codec::Vp9),
        b"V_MPEGH/ISO/HEVC" => Format::Hevc(t.private),
        b"V_MPEG4/ISO/AVC" => Format::Avc(t.private),
        _ => return None,
    };
    let v = &mut d.v;
    v.scale = 1_000_000;
    let first = v.entries.first()?.tick;
    for e in &mut v.entries {
        e.tick = e.tick.checked_sub(first)?
    }
    if matches!(format, Format::Avc(_) | Format::Hevc(_))
        || matches!(&format,Format::Extra(c) if c.reorder())
    {
        v.composition = v.entries.iter().map(|e| e.tick).collect();
        let mut pts = v.composition.clone();
        pts.sort_unstable();
        for (e, ts) in v.entries.iter_mut().zip(pts) {
            if e.key && e.tick != ts {
                if matches!(format, Format::Avc(_)) {
                    return None;
                }
                e.key = false;
            }
            e.tick = ts
        }
    }
    if v.entries.windows(2).any(|p| p[1].tick < p[0].tick) {
        return None;
    }
    let last = v.entries.last()?.tick;
    let interval = if t.duration > 0 {
        t.duration / 1000
    } else if v.entries.len() > 1 {
        last / (v.entries.len() - 1) as u64
    } else {
        40000
    };
    v.end = last.checked_add(interval.max(1))?;
    let aspect = if t.dw > 0 && t.dh > 0 {
        t.dw as f64 / t.dh as f64
    } else {
        t.w as f64 / t.h as f64
    };
    let language = |lang: &str| match lang {
        "rus" | "ru" => "Русский".to_owned(),
        "eng" | "en" => "Английский".to_owned(),
        "jpn" | "ja" => "Японский".to_owned(),
        "und" | "" => "Без указания языка".to_owned(),
        _ => lang.to_string(),
    };
    let mut choices = Choices {
        declared_audio: d.declared_audio,
        ..Default::default()
    };
    let mut audio = None;
    for (t, mut a, padding) in d.sounds {
        if t.encoded {
            continue;
        }
        let spec = (|| {
            if t.codec == b"A_OPUS" {
                a.scale = 48000;
                a.end = a
                    .end
                    .checked_sub((padding * 48000 + 500_000_000) / 1_000_000_000)?;
                let decoder = opus::Opus::open(&t.private, t.delay)?;
                Some((a, decoder.channels, Sound::Opus(Box::new(decoder))))
            } else {
                a.scale = t.rate;
                if t.codec == b"A_TRUEHD" {
                    if !a.entries.first()?.key {
                        return None;
                    }
                    return Some((a, 2, Sound::Lossless(lossless::Reader::truehd())));
                }
                if matches!(t.codec.as_slice(), b"A_AC3" | b"A_EAC3" | b"A_DTS") {
                    if !matches!(t.rate, 32000 | 44100 | 48000) || !(1..=8).contains(&t.channels) {
                        return None;
                    }
                    return Some((
                        a,
                        2,
                        Sound::Dolby(ac3::AudioDecoder::new(
                            match t.codec.as_slice() {
                                b"A_DTS" => ac3::Codec::Dts,
                                b"A_EAC3" => ac3::Codec::Enhanced,
                                _ => ac3::Codec::Ac3,
                            },
                            0,
                        )),
                    ));
                }
                if t.codec.starts_with(b"A_PCM/") {
                    return Some((
                        a,
                        t.channels as u8,
                        Sound::Pcm(packed::Kind::new(
                            t.bits,
                            t.codec == b"A_PCM/INT/BIG",
                            t.codec == b"A_PCM/FLOAT/IEEE",
                        )?),
                    ));
                }
                let (decoder, ch) = if t.codec == b"A_VORBIS" {
                    let trim = (padding
                        .checked_mul(t.rate as u64)?
                        .checked_add(500_000_000)?)
                        / 1_000_000_000;
                    a.end = a.end.checked_sub(trim)?;
                    packet_audio::DecoderState::vorbis(&t.private, t.rate, t.channels)?
                } else if t.codec.starts_with(b"A_MPEG/L") {
                    let delay = (t
                        .delay
                        .checked_mul(t.rate as u64)?
                        .checked_add(500_000_000)?)
                        / 1_000_000_000;
                    let trim = (padding
                        .checked_mul(t.rate as u64)?
                        .checked_add(500_000_000)?)
                        / 1_000_000_000;
                    a.end = a.end.checked_sub(trim)?;
                    packet_audio::DecoderState::mpeg(
                        t.codec.last()? - b'0',
                        t.rate,
                        t.channels,
                        delay,
                    )?
                } else if t.codec == b"A_FLAC" {
                    if let Some((reader, ch)) = lossless::Reader::deep_flac(&t.private, t.rate) {
                        return Some((a, ch, Sound::Lossless(reader)));
                    }
                    packet_audio::DecoderState::flac(&t.private, t.rate)?
                } else {
                    packet_audio::DecoderState::from_asc(&t.private, t.rate, 0)?
                };
                Some((a, ch, Sound::Packet(decoder)))
            }
        })();
        if let Some(x) = spec {
            choices.add(
                &mut audio,
                x,
                format!(
                    "{} {} · {}",
                    language(&t.lang),
                    t.name,
                    if matches!(
                        t.codec.as_slice(),
                        b"A_AC3" | b"A_EAC3" | b"A_DTS" | b"A_TRUEHD"
                    ) {
                        format!(
                            "{} {}",
                            match t.codec.as_slice() {
                                b"A_AC3" => "Dolby Digital",
                                b"A_EAC3" if t.joc => "Dolby Atmos · DD+ JOC",
                                b"A_EAC3" => "Dolby Digital Plus",
                                b"A_TRUEHD" => "Dolby TrueHD",
                                _ => "DTS Core",
                            },
                            match t.channels {
                                8 => "7.1",
                                6 => "5.1",
                                2 => "стерео",
                                1 => "моно",
                                _ => "многоканальный",
                            }
                        )
                    } else {
                        String::from_utf8_lossy(&t.codec[2..]).into_owned()
                    }
                ),
            )
        }
    }
    for (t, cues) in d.subs {
        if let Some(data) = crate::captions::embedded(&t.codec, &t.private, cues, first / 1000) {
            choices.subtitles.push((
                format!(
                    "{} {} · {}",
                    language(&t.lang),
                    t.name,
                    String::from_utf8_lossy(t.codec.strip_prefix(b"S_TEXT/").unwrap_or(&t.codec))
                ),
                data,
            ))
        }
    }
    Some(Layout {
        choices,
        spec: Spec {
            w: t.w,
            h: t.h,
            format,
            aspect,
        },
        index: d.v,
        audio,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn vint_boundaries() {
        for (bytes, expected) in [
            (&[0x81][..], 1),
            (&[0x41, 0xff], 511),
            (&[1, 0, 0, 0, 0, 0, 0, 5], 5),
        ] {
            assert_eq!(vint(&mut &bytes[..], false).unwrap().0, expected);
        }
        assert!(vint(&mut &[0][..], false).is_none());
        assert!(vint(&mut &[0x40][..], false).is_none());
    }
    #[test]
    fn block_lacing() {
        let name = std::env::temp_dir().join(format!("wv-lace-{}", std::process::id()));
        for (lace, bytes, want) in [
            (1, &[1u8, 2, 0, 0, 0, 0, 0][..], Some(vec![2, 3])),
            (2, &[2, 1, 1, 2, 2, 3, 3], Some(vec![2, 2, 2])),
            (3, &[2, 0x82, 0xc0, 1, 1, 2, 2, 2, 3], Some(vec![2, 3, 1])),
            (2, &[1, 9, 9, 9], None),
            (1, &[1, 255], None),
        ] {
            std::fs::write(&name, bytes).unwrap();
            let mut file = File::open(&name).unwrap();
            assert_eq!(
                sizes(
                    &mut Reader::new(&mut file).unwrap(),
                    bytes.len() as u64,
                    lace
                ),
                want
            );
        }
        std::fs::remove_file(name).unwrap();
    }
}

#[test]
fn long_movie_packet_limits() {
    let seconds = 4 * 60 * 60;
    let dts = seconds * 48000 / 512;
    let ac3 = seconds * 48000 / 1536;
    let video = seconds * 120;
    let units = seconds * 1200;
    let entry = std::mem::size_of::<Entry>();
    assert!(video < MAX_INDEX);
    assert!((video + 2 * dts + 5 * ac3 + units / 16) * entry + 4 * units < INDEX_BYTES);
    let mut used = 0;
    let mut a = Index {
        scale: 48000,
        ..Default::default()
    };
    let mut pos = 80u64 << 30;
    for i in 0..1200 {
        truehd_packet(&mut a, &mut used, pos, 300, 40, i % 16 == 0).unwrap();
        pos += 307;
    }
    assert_eq!(a.entries.len(), 75);
    assert_eq!(a.end, 48000);
    assert_eq!(a.near(0.5), 37);
    assert!(used < 1200 * entry / 2);
    truehd_packet(&mut a, &mut used, pos + 3_000_000, 8192, 40, false).unwrap();
    assert_eq!(a.entries.len(), 76);
    assert!(truehd_packet(&mut a, &mut used, pos, 8193, 40, false).is_none());
    let mut full = INDEX_BYTES;
    assert!(room(&mut Vec::<Entry>::new(), &mut full).is_none());
}

#[test]
fn progressive_checkpoints() {
    let mut next = 6_000_000;
    let mut checkpoints = vec![];
    for sec in 1..=3600 {
        let tick = sec * 1_000_000;
        if tick >= next {
            checkpoints.push(sec);
            next = next_prefix(tick);
        }
    }
    assert_eq!(checkpoints, [6, 36, 216, 1296]);
}
