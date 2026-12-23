// Indexed, self-contained QuickTime tracks. Reject complex edits,
// fragments and external sample sources instead of guessing timestamps.
use super::*;
fn be(b: &[u8], p: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(p..p + 4)?.try_into().ok()?))
}
fn short(b: &[u8], p: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(p..p + 2)?.try_into().ok()?))
}
fn long(b: &[u8], p: usize) -> Option<u64> {
    Some(u64::from_be_bytes(b.get(p..p + 8)?.try_into().ok()?))
}
struct Boxes<'a>(Vec<([u8; 4], &'a [u8])>);
impl<'a> Boxes<'a> {
    fn parse(mut bytes: &'a [u8]) -> Option<Self> {
        let mut list = Vec::new();
        while !bytes.is_empty() {
            let n = be(bytes, 0)? as usize;
            if n < 8 || list.len() >= 2048 {
                return None;
            }
            list.push((bytes.get(4..8)?.try_into().ok()?, bytes.get(8..n)?));
            bytes = bytes.get(n..)?;
        }
        Some(Self(list))
    }
    fn find(&self, id: &[u8; 4]) -> Option<&'a [u8]> {
        self.0.iter().find(|(k, _)| k == id).map(|x| x.1)
    }
    fn group(&self, id: &[u8; 4]) -> Option<Self> {
        Self::parse(self.find(id)?)
    }
}
fn table<'a>(b: &'a [u8], width: usize) -> Option<&'a [u8]> {
    let n = be(b, 4)? as usize;
    if be(b, 0)? != 0 || n > MAX_INDEX || b.len() != 8 + n * width {
        return None;
    }
    Some(&b[8..])
}
fn entries(tab: &Boxes<'_>, scale: u32, mdat: (u64, u64), pcm: Option<u32>) -> Option<Index> {
    if scale == 0 || tab.find(b"senc").is_some() {
        return None;
    }
    let (loc, width) = match (tab.find(b"stco"), tab.find(b"co64")) {
        (Some(a), None) => (a, 4),
        (None, Some(a)) => (a, 8),
        _ => return None,
    };
    let offsets = table(loc, width)?;
    let groups = table(tab.find(b"stsc")?, 12)?;
    let times = table(tab.find(b"stts")?, 8)?;
    let sizes = tab.find(b"stsz")?;
    let fixed = be(sizes, 4)?;
    let n = be(sizes, 8)? as usize;
    if n == 0 || be(sizes, 0)? != 0 || be(groups, 0)? != 1 {
        return None;
    }
    if let Some(align) = pcm {
        if fixed != align || times.len() != 8 || be(times, 0)? as usize != n || be(times, 4)? != 1 {
            return None;
        }
    } else if n > MAX_INDEX || (fixed == 0 && sizes.len() != 12 + 4 * n) {
        return None;
    }
    let mut index = Index {
        scale,
        ..Index::default()
    };
    let mut sample = 0;
    let mut g = 0;
    let mut tr = times.chunks_exact(8);
    let (mut left, mut delta) = (0u32, 0u32);
    let sync = tab.find(b"stss");
    for (i, idx) in offsets.chunks_exact(width).enumerate() {
        if g + 12 < groups.len() {
            let first = be(groups, g + 12)? as usize;
            if first <= i {
                return None;
            }
            if first == i + 1 {
                g += 12
            }
        }
        if be(groups, g + 8)? != 1 {
            return None;
        }
        let count = be(groups, g + 4)? as usize;
        if count == 0 || count > n - sample {
            return None;
        }
        let mut offset = if width == 4 {
            be(idx, 0)? as u64
        } else {
            long(idx, 0)?
        };
        if offset < mdat.0 || offset >= mdat.1 {
            return None;
        }
        if let Some(align) = pcm {
            let size = align.checked_mul(count as u32)?;
            index.add(offset, size, count as u32, true)?;
            offset = offset.checked_add(size as u64)?;
        } else {
            for id in sample..sample + count {
                if left == 0 {
                    let t = tr.next()?;
                    left = be(t, 0)?;
                    delta = be(t, 4)?;
                    if left == 0 {
                        return None;
                    }
                }
                left -= 1;
                let size = if fixed > 0 {
                    fixed
                } else {
                    be(sizes, 12 + id * 4)?
                };
                // tx3g may end with an empty zero-duration clear sample.
                if delta == 0
                    && size == 2
                    && id + 1 == n
                    && tab.find(b"stsd")?.get(12..16)? == b"tx3g"
                {
                    index.add(offset, size, 1, false)?;
                } else {
                    index.add(offset, size, delta, sync.is_none())?;
                }
                offset = offset.checked_add(size as u64)?;
            }
        }
        if offset > mdat.1 {
            return None;
        }
        sample += count;
    }
    if sample != n || g + 12 != groups.len() {
        return None;
    }
    if pcm.is_none() {
        if left != 0 || tr.next().is_some() {
            return None;
        }
        if let Some(stss) = sync {
            let mut prev = 0;
            for key in table(stss, 4)?.chunks_exact(4) {
                let k = be(key, 0)? as usize;
                if k <= prev {
                    return None;
                }
                index.entries.get_mut(k - 1)?.key = true;
                prev = k
            }
        }
    }
    Some(index)
}
// MP4 ctts gives composition offsets in decode order. Validate a closed
// presentation timeline and keep the random-access samples at GOP boundaries.
fn presentation(st: &Boxes<'_>, index: &mut Index, delay: u64) -> Option<()> {
    let Some(offsets) = st.find(b"ctts") else {
        return (delay == 0).then_some(());
    };
    let mut pts = Vec::with_capacity(index.entries.len());
    for run in table(offsets, 8)?.chunks_exact(8) {
        let n = be(run, 0)? as usize;
        let offset = be(run, 4)? as u64;
        if n == 0 || n > index.entries.len() - pts.len() {
            return None;
        }
        for e in &index.entries[pts.len()..pts.len() + n] {
            pts.push(e.tick.checked_add(offset)?.checked_sub(delay)?);
        }
    }
    if pts.len() != index.entries.len() {
        return None;
    }
    index.composition = pts.clone();
    let mut start = 0;
    for end in 1..=pts.len() {
        if end == pts.len() || index.entries[end].key {
            let first = pts[start];
            pts[start..end].sort_unstable();
            if pts[start] != first {
                return None;
            }
            start = end;
        }
    }
    if pts.first() != Some(&0) || *pts.last()? >= index.end || pts.windows(2).any(|p| p[0] >= p[1])
    {
        return None;
    }
    for (e, t) in index.entries.iter_mut().zip(pts) {
        e.tick = t;
    }
    Some(())
}
// An AAC-LC access unit always decodes to 1024 samples. Some MP4
// muxers preserve the full last packet in stts and trim it only in elst.
// Convert movie ticks once, before applying the priming delay.
fn audio_edit_end(length: u64, delay: u64, movie_ticks: u32, clock: u64, rate: u32) -> Option<u64> {
    if clock == 0 || rate == 0 || delay >= length || movie_ticks == 0 {
        return None;
    }
    let ticks = u64::from(movie_ticks).checked_mul(u64::from(rate))?;
    let full = (length - delay).checked_mul(clock)?;
    if ticks.abs_diff(full) <= u64::from(rate) {
        return Some(length);
    }
    let end = ticks
        .checked_add(clock / 2)?
        .checked_div(clock)?
        .checked_add(delay)?;
    (end > delay && end < length && length - end < 1024).then_some(end)
}

#[test]
fn trim_aac_access_unit() {
    assert_eq!(
        audio_edit_end(484352, 1024, 723600, 48000, 32000),
        Some(483424)
    );
    assert_eq!(
        audio_edit_end(484352, 1024, 724992, 48000, 32000),
        Some(484352)
    );
    assert_eq!(
        audio_edit_end(484352, 1024, 724993, 48000, 32000),
        Some(484352)
    );
    assert_eq!(audio_edit_end(484352, 1024, 724994, 48000, 32000), None);
    assert_eq!(audio_edit_end(484352, 1024, 722000, 48000, 32000), None);
    assert_eq!(audio_edit_end(1024, 1024, 1, 1000, 32000), None);
    assert_eq!(audio_edit_end(1024, 0, 0, 1000, 32000), None);
    assert_eq!(audio_edit_end(1024, 0, 23, 1000, 44100), Some(1024));
}

pub(super) fn parse(f: &mut (impl Read + Seek), len: u64) -> Option<Layout> {
    let (mut movie, mut media) = (None, None);
    let mut pos = 0;
    for _ in 0..512 {
        if pos == len {
            break;
        }
        let mut header = [0u8; 16];
        at(f, pos, &mut header[..8])?;
        let (size, h) = match be(&header, 0)? {
            0 => (len - pos, 8),
            1 => {
                at(f, pos + 8, &mut header[8..])?;
                (long(&header, 8)?, 16)
            }
            n => (n as u64, 8),
        };
        if size < h || size > len - pos {
            return None;
        }
        match &header[4..8] {
            b"moov" if movie.is_none() => movie = Some(region(f, pos + h, size - h)?),
            b"mdat" if media.is_none() => media = Some((pos + h, pos + size)),
            b"moof" | b"mdat" | b"moov" => return None,
            _ => {}
        }
        pos += size;
    }
    if pos != len {
        return None;
    }
    let mdat = media?;
    let moov = Boxes::parse(movie.as_deref()?)?;
    if moov.find(b"mvex").is_some() {
        return None;
    }
    let mvhd = moov.find(b"mvhd")?;
    if *mvhd.first()? != 0 {
        return None;
    }
    let clock = be(mvhd, 12)? as u64;
    if clock == 0 {
        return None;
    }
    let mut choices = Choices::default();
    let (mut video, mut audio) = (None, None);
    for (_, t) in moov.0.iter().filter(|(k, _)| k == b"trak") {
        let track = Boxes::parse(t)?;
        let tk = track.find(b"tkhd")?;
        if tk.first() != Some(&0) {
            return None;
        }
        let md = track.group(b"mdia")?;
        let header = md.find(b"mdhd")?;
        if header.first() != Some(&0) {
            return None;
        }
        let scale = be(header, 12)?;
        let length = be(header, 16)? as u64;
        let language = short(header, 20).unwrap_or(0);
        let lang: String = [10, 5, 0]
            .into_iter()
            .map(|n| (((language >> n) & 31) as u8 + 96) as char)
            .filter(|c| c.is_ascii_lowercase())
            .collect();
        let handler = md.find(b"hdlr")?.get(8..12)?;
        if handler == b"vide" && be(tk, 0)? & 1 == 0 {
            continue;
        }
        if matches!(handler, b"sbtl" | b"text" | b"subt") {
            if choices.subtitles.len() < 24 {
                if let Some(text) = timed_text(f, &md, scale, mdat) {
                    choices.subtitles.push((format!("{lang} · tx3g"), text));
                }
            }
            continue;
        }
        if handler != b"vide" && handler != b"soun" {
            continue;
        }
        if handler == b"soun" {
            let sample = md.group(b"minf")?.group(b"stbl")?.find(b"stsd")?;
            if !matches!(sample.get(12..16)?, b"Opus" | b"mp4a" | b"sowt" | b"twos") {
                continue;
            }
        }
        let mut delay = 0u64;
        let mut leading_gap = 0u64;
        let mut audio_end = length;
        if let Some(ed) = track.find(b"edts") {
            let edit = Boxes::parse(ed)?.find(b"elst")?;
            if be(edit, 0)? != 0 {
                return None;
            }
            let base = match be(edit, 4)? {
                1 => 8,
                2 if be(edit, 12)? == u32::MAX
                    && be(edit, 16)? == 65536
                    && md.find(b"hdlr")?.get(8..12)? == b"vide" =>
                {
                    leading_gap = u64::from(be(edit, 8)?) * u64::from(scale) / clock;
                    20
                }
                _ => return None,
            };
            if be(edit, base + 8)? != 65536 {
                return None;
            }
            delay = be(edit, base + 4)? as u64;
            let ticks = be(edit, base)?;
            if md.find(b"hdlr")?.get(8..12)? == b"soun" {
                audio_end = audio_edit_end(length, delay, ticks, clock, scale)?;
            } else if (u64::from(ticks) * u64::from(scale)).abs_diff(length * clock)
                > u64::from(scale)
            {
                return None;
            }
        }
        let minf = md.group(b"minf")?;
        let refs = minf.group(b"dinf")?.find(b"dref")?;
        if be(refs, 4)? != 1 || refs.get(12..16)? != b"url " || be(refs, 16)? & 1 == 0 {
            return None;
        }
        let st = minf.group(b"stbl")?;
        let sd = st.find(b"stsd")?;
        if be(sd, 4)? != 1 || short(sd, 22)? != 1 || be(sd, 8)? as usize != sd.len() - 8 {
            return None;
        }
        let codec = sd.get(12..16)?;
        match md.find(b"hdlr")?.get(8..12)? {
            b"vide" if video.is_none() => {
                let w = short(sd, 40)? as i32;
                let h = short(sd, 42)? as i32;
                if !matches!(codec, b"avc1" | b"hvc1" | b"hev1")
                    && (delay != 0 || st.find(b"ctts").is_some())
                {
                    return None;
                }
                let format = match codec {
                    b"av01" => Format::Web(web::Codec::Av1),
                    b"vp09" => Format::Web(web::Codec::Vp9),
                    b"hvc1" | b"hev1" => {
                        Format::Hevc(Boxes::parse(sd.get(94..)?)?.find(b"hvcC")?.to_vec())
                    }
                    b"avc1" => Format::Avc(Boxes::parse(sd.get(94..)?)?.find(b"avcC")?.to_vec()),
                    b"rle " => Format::Rle(short(sd, 90)? as i32),
                    b"jpeg" => Format::Jpeg,
                    _ => return None,
                };
                for (i, m) in [65536, 0, 0, 0, 65536, 0, 0, 0, 1 << 30]
                    .into_iter()
                    .enumerate()
                {
                    if be(tk, 40 + 4 * i)? != m {
                        return None;
                    }
                }
                let mut aspect = w as f64 / h as f64;
                let extra = Boxes::parse(sd.get(94..)?)?;
                if extra.find(b"fiel").is_some_and(|v| v.first() != Some(&1)) {
                    return None;
                }
                if let Some(p) = extra.find(b"pasp") {
                    aspect *= be(p, 0)? as f64 / be(p, 4)? as f64
                }
                let mut index = entries(&st, scale, mdat, None)?;
                if matches!(codec, b"avc1" | b"hvc1" | b"hev1") {
                    presentation(&st, &mut index, delay)?;
                }
                if index.end != length {
                    return None;
                }
                if leading_gap != 0 {
                    if !matches!(format, Format::Web(_)) {
                        return None;
                    }
                    for e in &mut index.entries {
                        e.tick = e.tick.checked_add(leading_gap)?
                    }
                    index.end = index.end.checked_add(leading_gap)?;
                }
                video = Some((
                    Spec {
                        w,
                        h,
                        format,
                        aspect,
                    },
                    index,
                ))
            }
            b"soun" if choices.labels.len() < 24 => {
                if !matches!(codec, b"mp4a" | b"Opus" | b"sowt" | b"twos") {
                    continue;
                }
                let spec = (|| {
                    if st.find(b"ctts").is_some() {
                        return None;
                    }
                    if audio_end != length && codec != b"mp4a" {
                        return None;
                    }
                    if codec == b"Opus" && scale == 48000 && short(sd, 24)? == 0 {
                        let cfg = Boxes::parse(sd.get(44..)?)?.find(b"dOps")?;
                        if cfg.len() < 11 || cfg[0] != 0 || cfg[10] > 1 {
                            return None;
                        }
                        let mut head = *b"OpusHead\x01\0\0\0\0\0\0\0\0\0\0";
                        head[9] = cfg[1];
                        head[10..12].copy_from_slice(&short(cfg, 2)?.to_le_bytes());
                        head[16..18].copy_from_slice(&short(cfg, 8)?.to_le_bytes());
                        let pre = if delay == 0 {
                            0
                        } else {
                            delay.checked_mul(1_000_000_000)? / 48000
                        };
                        let mut head = head.to_vec();
                        if cfg[10] == 1 {
                            head[18] = 1;
                            head.extend_from_slice(cfg.get(11..13 + cfg[1] as usize)?);
                        }
                        let opus = opus::Opus::open(&head, pre)?;
                        let index = entries(&st, scale, mdat, None)?;
                        if index.end != length || opus.delay >= length {
                            return None;
                        }
                        return Some((index, opus.channels, Sound::Opus(Box::new(opus))));
                    }
                    if codec == b"mp4a" && short(sd, 24)? == 0 {
                        let extra = Boxes::parse(sd.get(44..)?)?;
                        let (aac, ch) = aac::Aac::open(extra.find(b"esds")?, scale, delay)?;
                        let mut index = entries(&st, scale, mdat, None)?;
                        if index.end != length
                            || delay >= audio_end
                            || index.entries.last()?.tick >= audio_end
                        {
                            return None;
                        }
                        index.end = audio_end;
                        return Some((index, ch, Sound::Aac(aac)));
                    }
                    if delay != 0
                        || !matches!(codec, b"sowt" | b"twos")
                        || short(sd, 24)? != 0
                        || short(sd, 34)? != 16
                        || be(sd, 40)? as u64 != scale as u64 * 65536
                    {
                        return None;
                    }
                    let ch = short(sd, 32)?;
                    if !(1..=2).contains(&ch) {
                        return None;
                    }
                    let index = entries(&st, scale, mdat, Some(ch as u32 * 2))?;
                    if index.end != length {
                        return None;
                    }
                    Some((index, ch as u8, Sound::Pcm(codec == b"twos")))
                })();
                if let Some(x) = spec {
                    choices.add(
                        &mut audio,
                        x,
                        format!("{lang} · {}", String::from_utf8_lossy(codec)),
                    )
                } else if matches!(codec, b"sowt" | b"twos")
                    || (codec == b"mp4a" && short(sd, 32)? <= 2 && audio.is_none())
                {
                    return None;
                }
            }
            _ => return None,
        }
    }
    let (spec, index) = video?;
    Some(Layout {
        spec,
        index,
        audio,
        choices,
    })
}

fn timed_text(
    f: &mut (impl Read + Seek),
    md: &Boxes,
    scale: u32,
    mdat: (u64, u64),
) -> Option<std::ffi::CString> {
    let st = md.group(b"minf")?.group(b"stbl")?;
    if st.find(b"stsd")?.get(12..16)? != b"tx3g" {
        return None;
    }
    let idx = entries(&st, scale, mdat, None)?;
    let mut cues = vec![];
    let mut total = 0usize;
    for (i, e) in idx.entries.iter().enumerate() {
        if e.size <= 2 {
            continue;
        }
        total += e.size as usize;
        if total > 2 << 20 || cues.len() >= 30000 {
            return None;
        }
        let data = region(f, e.offset, e.size as u64)?;
        let txt = data.get(2..2 + short(&data, 0)? as usize)?;
        let stop = idx.entries.get(i + 1).map_or(idx.end, |e| e.tick);
        cues.push((
            e.tick.checked_mul(1000)? / scale as u64,
            (stop - e.tick).checked_mul(1000)? / scale as u64,
            txt.to_vec(),
        ));
    }
    crate::captions::embedded(b"tx3g", &[], cues, 0)
}
