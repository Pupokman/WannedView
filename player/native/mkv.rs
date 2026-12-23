// Seekable Matroska / WebM. Only offsets are retained, not the compressed payloads.
// Every child element is constrained to the enclosing element and the file size.
use super::*;
use std::io::BufReader;
type Reader<'a> = BufReader<&'a mut File>;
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
    let from = f.stream_position().ok()?;
    f.seek_relative(
        i64::try_from(pos)
            .ok()?
            .checked_sub(i64::try_from(from).ok()?)?,
    )
    .ok()
}
fn element(f: &mut Reader, pos: u64, end: u64) -> Option<Element> {
    jump(f, pos)?;
    let id = vint(f, true)?.0;
    let (len, n) = vint(f, false)?;
    let start = f.stream_position().ok()?;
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
#[derive(Default)]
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
    duration: u64,
    delay: u64,
    encoded: bool,
}
fn track(f: &mut Reader, e: Element) -> Option<TrackInfo> {
    let mut t = TrackInfo::default();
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
                    if f.stream_position().ok()? >= end || n > MAX_PACKET {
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
                let len = end.checked_sub(f.stream_position().ok()?)?;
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
    let last = end
        .checked_sub(f.stream_position().ok()?)?
        .checked_sub(sum)?;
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
#[derive(Default)]
struct Demux {
    video: TrackInfo,
    sounds: Vec<(TrackInfo, Index, u64)>,
    subs: Vec<(TrackInfo, Vec<(u64, u64, Vec<u8>)>)>,
    text_bytes: usize,
    entries: usize,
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
        let sizes = sizes(f, e.end, (flags >> 1) & 3)?;
        let mut offset = f.stream_position().ok()?;
        let ts = base
            .checked_add_signed(i64::from(rel))
            .unwrap_or(0)
            .checked_mul(self.scale)?;
        for (j, size) in sizes.into_iter().enumerate() {
            self.entries += 1;
            if self.entries > MAX_INDEX * 4 {
                return None;
            }
            if track == self.video.num {
                if self.v.entries.len() >= MAX_INDEX || j > 0 && self.video.duration == 0 {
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
                let dur = if t.codec == b"A_OPUS" {
                    opus_duration(f, offset, size)?
                } else {
                    1024
                };
                a.add(offset, size, dur, true)?;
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
    let mut f = BufReader::with_capacity(32768, file);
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
    seg?.each(&mut f, |f, e| {
        match e.id {
            0x1549a966 => e.each(f, |f, x| {
                if x.id == 0x2ad7b1 {
                    d.scale = x.uint(f)?
                }
                Some(())
            })?,
            0x1654ae6b => e.each(f, |f, x| {
                if x.id == 0xae {
                    let t = track(f, x)?;
                    if t.encoded || t.num == 0 {
                        return Some(());
                    }
                    match t.codec.as_slice() {
                        b"V_AV1" | b"V_VP9" | b"V_MPEGH/ISO/HEVC" | b"V_MPEG4/ISO/AVC"
                            if d.video.num == 0 =>
                        {
                            d.video = t
                        }
                        b"A_OPUS" | b"A_AAC" if d.sounds.len() < 24 => {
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
                if clusters.len() >= MAX_INDEX {
                    return None;
                }
                clusters.push(e)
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
    let t = d.video;
    let format = match t.codec.as_slice() {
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
    if matches!(format, Format::Avc(_) | Format::Hevc(_)) {
        v.composition = v.entries.iter().map(|e| e.tick).collect();
        let mut pts = v.composition.clone();
        pts.sort_unstable();
        for (e, ts) in v.entries.iter_mut().zip(pts) {
            if e.key && e.tick != ts {
                return None;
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
    let mut choices = Choices::default();
    let mut audio = None;
    for (t, mut a, padding) in d.sounds {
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
                let (decoder, ch) = aac::Aac::from_asc(&t.private, t.rate, 0)?;
                Some((a, ch, Sound::Aac(decoder)))
            }
        })();
        if let Some(x) = spec {
            choices.add(
                &mut audio,
                x,
                format!(
                    "{} {} · {}",
                    t.lang,
                    t.name,
                    String::from_utf8_lossy(&t.codec[2..])
                ),
            )
        }
    }
    for (t, cues) in d.subs {
        if let Some(data) = crate::captions::embedded(&t.codec, &t.private, cues, first / 1000) {
            choices.subtitles.push((
                format!(
                    "{} {} · {}",
                    t.lang,
                    t.name,
                    String::from_utf8_lossy(&t.codec)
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
                sizes(&mut BufReader::new(&mut file), bytes.len() as u64, lace),
                want
            );
        }
        std::fs::remove_file(name).unwrap();
    }
}
