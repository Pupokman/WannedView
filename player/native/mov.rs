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
    let rows = if pcm.is_some() {
        offsets.len() / width
    } else {
        n
    };
    if rows as u64 > mdat.1.checked_sub(mdat.0)? {
        return None;
    }
    index.entries.try_reserve_exact(rows).ok()?;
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
fn presentation(st: &Boxes<'_>, index: &mut Index, delay: u64, hevc: bool) -> Option<()> {
    let Some(offsets) = st.find(b"ctts") else {
        return (delay == 0).then_some(());
    };
    // ctts v1 permits signed offsets for B frames. Validate sample
    // counts and retain the same closed-GOP and edit-list checks as v0.
    let signed = match be(offsets, 0)? {
        0 => false,
        0x0100_0000 => true,
        _ => return None,
    };
    let runs = be(offsets, 4)? as usize;
    if runs > MAX_INDEX || offsets.len() != 8 + runs * 8 {
        return None;
    }
    let mut pts = Vec::with_capacity(index.entries.len());
    for run in offsets[8..].chunks_exact(8) {
        let n = be(run, 0)? as usize;
        let raw = be(run, 4)?;
        let offset = if signed {
            i64::from(raw as i32)
        } else {
            i64::from(raw)
        };
        if n == 0 || n > index.entries.len() - pts.len() {
            return None;
        }
        for e in &index.entries[pts.len()..pts.len() + n] {
            pts.push(e.tick.checked_add_signed(offset)?.checked_sub(delay)?);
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
            if pts[start] != first && (!hevc || start == 0) {
                return None;
            }
            // A CRA can precede leading pictures in decoding order. Its
            // compressed index is not a safe closed-GOP seek position.
            if pts[start] != first {
                index.entries[start].key = false;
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
// High movie timescales can exceed 32 bits even for a feature film.
// Version 1 widens duration and signed media time, but not the rate.
fn edit_times(edit: &[u8], allow_leading_gap: bool) -> Option<(u64, u64, u64)> {
    let width = match be(edit, 0)? {
        0 => 12,
        0x0100_0000 => 20,
        _ => return None,
    };
    let count = be(edit, 4)? as usize;
    if !(count == 1 || count == 2 && allow_leading_gap) || edit.len() != 8 + count * width {
        return None;
    }
    let row = |offset: usize| -> Option<(u64, i64)> {
        if be(edit, offset + width - 4)? != 65536 {
            return None;
        }
        Some(if width == 12 {
            (
                u64::from(be(edit, offset)?),
                i64::from(be(edit, offset + 4)? as i32),
            )
        } else {
            (long(edit, offset)?, long(edit, offset + 8)? as i64)
        })
    };
    let empty = if count == 2 {
        let (gap, time) = row(8)?;
        if time != -1 {
            return None;
        }
        gap
    } else {
        0
    };
    let (duration, start) = row(8 + (count - 1) * width)?;
    Some((duration, start.try_into().ok()?, empty))
}
#[test]
fn movie_v1_edits() {
    let mut b: Vec<u8> = [0x01000000u32, 1, 1, 0x49970000, 0, 1024, 65536]
        .into_iter()
        .flat_map(u32::to_be_bytes)
        .collect();
    assert_eq!(edit_times(&b, false), Some((5_529_600_000, 1024, 0)));
    assert_eq!(
        audio_edit_end(691201024, 1024, 5_529_600_000, 384000, 48000),
        Some(691201024)
    );
    b[16] = 0x80;
    assert_eq!(edit_times(&b, false), None);
    b[16] = 0;
    b.pop();
    assert_eq!(edit_times(&b, true), None);
    let double: Vec<u8> = [
        0x01000000u32,
        2,
        0,
        160,
        u32::MAX,
        u32::MAX,
        65536,
        0,
        4096,
        0,
        0,
        65536,
    ]
    .into_iter()
    .flat_map(u32::to_be_bytes)
    .collect();
    assert_eq!(edit_times(&double, true), Some((4096, 0, 160)));
    assert_eq!(edit_times(&double, false), None);
}

// An AAC-LC access unit always decodes to 1024 samples. Some MP4
// muxers preserve the full last packet in stts and trim it only in elst.
// Convert movie ticks once, before applying the priming delay.
fn audio_edit_end(length: u64, delay: u64, movie_ticks: u64, clock: u64, rate: u32) -> Option<u64> {
    if clock == 0 || rate == 0 || delay >= length || movie_ticks == 0 {
        return None;
    }
    let ticks = u128::from(movie_ticks) * u128::from(rate);
    let full = u128::from(length - delay) * u128::from(clock);
    if ticks.abs_diff(full) <= u128::from(rate) {
        return Some(length);
    }
    let end = rounded_audio_end(ticks, clock, delay)?;
    (end > delay && end < length && length - end < 1024).then_some(end)
}

fn rounded_audio_end(ticks: u128, clock: u64, delay: u64) -> Option<u64> {
    u64::try_from((ticks + u128::from(clock / 2)).checked_div(u128::from(clock))?)
        .ok()?
        .checked_add(delay)
}

// AAC-LC configurations accepted by from_asc decode 1024 samples per
// access unit. Some muxers round timestamps through a millisecond clock:
// at 44.1 kHz even a perfectly continuous stream can have 1018/1042 ticks.
// Validate absolute offsets within each continuous run. A forward jump
// starts a new run at the muxer's timestamp; the AAC reader supplies the
// unoccupied interval. Playback and seeking share this corrected index.
fn align_aac_clock(index: &mut Index, edit_end: Option<u64>) {
    const UNIT: u64 = 1024;
    let tolerance = u64::from(index.scale).div_ceil(1000);
    let mut adjusted = false;
    let mut expected = 0u64;
    let mut previous = 0u64;
    for entry in &index.entries {
        if entry.tick.abs_diff(expected) > tolerance {
            // A sequence of small timing errors accumulating in one direction
            // isn't a hole. Nor is a backwards step or an overlapping edit.
            if entry.tick < expected || entry.tick.saturating_sub(previous) <= UNIT + tolerance {
                return;
            }
            expected = entry.tick;
            adjusted = true;
        }
        adjusted |= entry.tick != expected;
        previous = entry.tick;
        expected += UNIT;
    }
    let Some(last) = index.entries.last() else {
        return;
    };
    let tail = index.end.saturating_sub(last.tick);
    if tail == 0 || tail > UNIT + tolerance || (!adjusted && tail <= UNIT) {
        return;
    }
    // Compute the final trim on the original timeline, before moving the
    // last packet. Keep the edit's leading encoder delay in the decoder.
    let stop = edit_end.unwrap_or(index.end).min(index.end);
    let keep = stop.saturating_sub(last.tick).min(UNIT);
    if keep == 0 {
        return;
    }
    let mut clock = 0u64;
    for entry in &mut index.entries {
        if entry.tick.abs_diff(clock) <= tolerance {
            entry.tick = clock;
        }
        clock = entry.tick + UNIT;
    }
    index.end = clock - UNIT + keep;
}

#[test]
fn aac_clock_rounding_and_last_edit() {
    let mut idx = Index {
        scale: 44100,
        ..Default::default()
    };
    for delta in [
        1024, 1024, 1024, 1024, 1024, 1024, 1042, 1024, 1020, 1018, 1024,
    ] {
        idx.add(idx.entries.len() as u64, 1, delta, true).unwrap();
    }
    let end = idx.end;
    let mut untrimmed = idx.clone();
    align_aac_clock(&mut untrimmed, None);
    assert_eq!(untrimmed.end, 11 * 1024);
    align_aac_clock(&mut idx, Some(end - 28));
    assert_eq!(idx.end, 10 * 1024 + 996);
    for (i, e) in idx.entries.iter().enumerate() {
        assert_eq!((e.offset, e.tick), (i as u64, i as u64 * 1024));
    }
    // An ordinary track keeps the demuxer's existing end even when an
    // edit list rounded to movie timescale would cut a few extra samples.
    let stop = idx.end;
    align_aac_clock(&mut idx, Some(stop - 4));
    assert_eq!(idx.end, stop);
}

#[test]
fn aac_clock_restarts_after_each_gap() {
    let mut idx = Index {
        scale: 44100,
        ..Default::default()
    };
    for d in [1024, 1025, 1023, 3800, 1023, 1025, 3104, 1023, 1025, 1024] {
        idx.add(0, 1, d, true).unwrap();
    }
    let cut = idx.end - 6;
    align_aac_clock(&mut idx, Some(cut));
    assert_eq!(idx.end, 10 * 1024 + 2776 + 2080 - 6);
    for (i, e) in idx.entries.iter().enumerate() {
        let offset = match i {
            0..=3 => 0,
            4..=6 => 2776,
            _ => 4856,
        };
        assert_eq!(e.tick, i as u64 * 1024 + offset);
    }
}

#[test]
fn aac_clock_does_not_hide_discontinuities() {
    for deltas in [
        [1042, 1024, 1540, 508, 1024],
        [1042, 1042, 1042, 1024, 1024],
        [1018, 1024, 1024, 1024, 2048],
    ] {
        let mut idx = Index {
            scale: 44100,
            ..Default::default()
        };
        for d in deltas {
            idx.add(0, 10, d, true).unwrap();
        }
        let before = idx.clone();
        align_aac_clock(&mut idx, None);
        assert_eq!(idx.end, before.end);
        assert!(idx
            .entries
            .iter()
            .zip(&before.entries)
            .all(|(a, b)| a.tick == b.tick));
    }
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

fn media_header(md: &Boxes<'_>) -> Option<(u32, u64, String)> {
    let header = md.find(b"mdhd")?;
    let (scale, length, language) = match header.first()? {
        0 => (
            be(header, 12)?,
            be(header, 16)? as u64,
            short(header, 20).unwrap_or(0),
        ),
        1 => (
            be(header, 20)?,
            long(header, 24)?,
            short(header, 32).unwrap_or(0),
        ),
        _ => return None,
    };
    let lang: String = [10, 5, 0]
        .into_iter()
        .map(|n| (((language >> n) & 31) as u8 + 96) as char)
        .filter(|c| c.is_ascii_lowercase())
        .collect();
    Some((scale, length, lang))
}
fn sample_table<'a>(md: &Boxes<'a>) -> Option<(Boxes<'a>, &'a [u8])> {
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
    Some((st, sd))
}
fn audio_track(
    f: &mut (impl Read + Seek),
    track: &Boxes<'_>,
    md: &Boxes<'_>,
    clock: u64,
    mdat: (u64, u64),
) -> Option<(AudioSpec, String)> {
    let (scale, length, lang) = media_header(md)?;
    let (st, sd) = sample_table(md)?;
    let codec = sd.get(12..16)?;
    let mut delay = 0u64;
    let mut audio_end = length;
    let mut exact_edit_end = None;
    let mut leading_gap = 0u64;
    if let Some(ed) = track.find(b"edts") {
        let edit = Boxes::parse(ed)?.find(b"elst")?;
        let (ticks, start, empty) = edit_times(edit, codec == b"mp4a")?;
        leading_gap =
            u64::try_from(u128::from(empty) * u128::from(scale) / u128::from(clock)).ok()?;
        delay = start;
        audio_end = audio_edit_end(length, delay, ticks, clock, scale)?;
        exact_edit_end = rounded_audio_end(u128::from(ticks) * u128::from(scale), clock, delay);
    }
    let x = (|| {
        if st.find(b"ctts").is_some() {
            return None;
        }
        if matches!(codec, b"ac-3" | b"ec-3" | b"ac-4" | b"alac" | b"fLaC") {
            let mut index = entries(&st, scale, mdat, None)?;
            if index.end != length || delay >= audio_end || index.entries.last()?.tick >= audio_end
            {
                return None;
            }
            index.end = audio_end;
            if codec == b"ac-4" && delay == 0 {
                let first = index.entries.first()?;
                if first.size > 131072 {
                    return None;
                }
                let pkt = region(f, first.offset, first.size as u64)?;
                let (_, hz, _) = ac4::info(&pkt)?;
                if hz != scale {
                    return None;
                }
                return Some((
                    index,
                    2,
                    Sound::Dolby(ac3::AudioDecoder::new(ac3::Codec::Ac4, 0)),
                ));
            }
            if matches!(codec, b"ac-3" | b"ec-3")
                && matches!(scale, 32000 | 44100 | 48000)
                && delay <= 1536
            {
                return Some((
                    index,
                    2,
                    Sound::Dolby(ac3::AudioDecoder::new(
                        if codec == b"ac-3" {
                            ac3::Codec::Ac3
                        } else {
                            ac3::Codec::Enhanced
                        },
                        delay,
                    )),
                ));
            }
            let offset = match short(sd, 24)? {
                0 => 44,
                1 => 60,
                _ => return None,
            };
            let boxes = Boxes::parse(sd.get(offset..)?)?;
            let (decoder, ch) = if codec == b"alac" {
                let config = boxes
                    .find(b"alac")
                    .or_else(|| boxes.group(b"wave")?.find(b"alac"))?;
                packet_audio::DecoderState::alac(config.get(4..)?, scale, delay)?
            } else if codec == b"fLaC" && delay == 0 {
                let mut flac = b"fLaC".to_vec();
                flac.extend_from_slice(boxes.find(b"dfLa")?.get(4..)?);
                if let Some((reader, ch)) = lossless::Reader::deep_flac(&flac, scale) {
                    return Some((index, ch, Sound::Lossless(reader)));
                }
                packet_audio::DecoderState::flac(&flac, scale)?
            } else {
                return None;
            };
            return Some((index, ch, Sound::Packet(decoder)));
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
            let (aac, ch) = packet_audio::DecoderState::open(
                extra.find(b"esds")?,
                scale,
                delay,
                short(sd, 32)?,
            )?;
            let mut index = entries(&st, scale, mdat, None)?;
            if index.end != length || delay >= audio_end || index.entries.last()?.tick >= audio_end
            {
                return None;
            }
            index.end = audio_end;
            if aac.is_aac_lc() {
                align_aac_clock(&mut index, exact_edit_end);
                if index.end <= delay {
                    return None;
                }
                if leading_gap != 0 {
                    for e in &mut index.entries {
                        e.tick = e.tick.checked_add(leading_gap)?;
                    }
                    index.end = index.end.checked_add(leading_gap)?;
                }
            } else if leading_gap != 0 {
                return None;
            }
            return Some((index, ch, Sound::Packet(aac)));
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
        Some((
            index,
            ch as u8,
            Sound::Pcm(packed::Kind::Integer(2, codec == b"twos")),
        ))
    })()?;
    let name = match codec {
        b"ec-3" => {
            let joc =
                x.0.entries
                    .first()
                    .filter(|e| e.size <= 131072)
                    .and_then(|e| region(f, e.offset, e.size as u64))
                    .is_some_and(|data| ac3::signals_joc(&data));
            if joc {
                "Dolby Atmos · DD+ JOC".into()
            } else {
                "Dolby Digital Plus".into()
            }
        }
        b"ac-3" => "Dolby Digital".into(),
        b"ac-4" => "Dolby AC-4".into(),
        _ => String::from_utf8_lossy(codec),
    };
    Some((x, format!("{lang} · {name}")))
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
            b"moov" if movie.is_none() => {
                // Long high-rate files can have many co64 offsets. Only read
                // their table, keeping the stricter limits on packet payloads.
                let n = usize::try_from(size - h).ok()?;
                if n > 96 << 20 {
                    return None;
                }
                let mut data = Vec::new();
                data.try_reserve_exact(n).ok()?;
                data.resize(n, 0);
                at(f, pos + h, &mut data)?;
                movie = Some(data);
            }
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
    let clock = be(
        mvhd,
        match mvhd.first()? {
            0 => 12,
            1 => 20,
            _ => return None,
        },
    )? as u64;
    if clock == 0 {
        return None;
    }
    let mut choices = Choices::default();
    let (mut video, mut audio) = (None, None);
    let mut remaining = INDEX_BYTES;
    let mut account = |index: &Index| -> Option<()> {
        remaining = remaining.checked_sub(
            index.entries.capacity() * std::mem::size_of::<Entry>()
                + index.composition.capacity() * 8,
        )?;
        Some(())
    };
    for (_, t) in moov.0.iter().filter(|(k, _)| k == b"trak") {
        let track = Boxes::parse(t)?;
        let md = track.group(b"mdia")?;
        let handler = md.find(b"hdlr")?.get(8..12)?;
        if handler == b"soun" {
            // A bad audio description, edit or index only invalidates that
            // track. Keep enforcing the total budget on all accepted indices.
            choices.declared_audio = true;
            if choices.labels.len() < 24 {
                if let Some((x, name)) = audio_track(f, &track, &md, clock, mdat) {
                    account(&x.0)?;
                    choices.add(&mut audio, x, name);
                }
            }
            continue;
        }
        let (scale, length, lang) = media_header(&md)?;
        if matches!(handler, b"sbtl" | b"text" | b"subt") {
            if choices.deferred.len() < 24 {
                if let Some(idx) = text_index(&md, scale, mdat) {
                    account(&idx)?;
                    choices.deferred.push((format!("{lang} · tx3g"), idx));
                }
            }
            continue;
        }
        if handler != b"vide" {
            continue;
        }
        let tk = track.find(b"tkhd")?;
        if be(tk, 0)? & 1 == 0 {
            continue;
        }
        if video.is_some() {
            return None;
        }
        let matrix = match tk.first()? {
            0 => 40,
            1 => 52,
            _ => return None,
        };
        let mut delay = 0u64;
        let mut leading_gap = 0u64;
        if let Some(ed) = track.find(b"edts") {
            let edit = Boxes::parse(ed)?.find(b"elst")?;
            let (ticks, start, empty) = edit_times(edit, true)?;
            leading_gap =
                u64::try_from(u128::from(empty) * u128::from(scale) / u128::from(clock)).ok()?;
            delay = start;
            if (u128::from(ticks) * u128::from(scale))
                .abs_diff(u128::from(length) * u128::from(clock))
                > u128::from(scale)
            {
                return None;
            }
        }
        let (st, sd) = sample_table(&md)?;
        let codec = sd.get(12..16)?;
        let w = short(sd, 40)? as i32;
        let h = short(sd, 42)? as i32;
        if !matches!(codec, b"avc1" | b"hvc1" | b"hev1" | b"dvhe" | b"dvh1")
            && (delay != 0 || st.find(b"ctts").is_some())
        {
            return None;
        }
        let format = match codec {
            b"av01" => Format::Web(web::Codec::Av1),
            b"vp09" => Format::Web(web::Codec::Vp9),
            b"hvc1" | b"hev1" | b"dvhe" | b"dvh1" => {
                let boxes = Boxes::parse(sd.get(94..)?)?;
                if matches!(codec, b"dvhe" | b"dvh1") {
                    // Only the backward-compatible HEVC base layer.
                    // Profile 5 uses a colour encoding we cannot display.
                    let record = boxes.find(b"dvvC").or_else(|| boxes.find(b"dvcC"))?;
                    if !compatible_base(record) {
                        return None;
                    }
                }
                Format::Hevc(boxes.find(b"hvcC")?.to_vec())
            }
            b"avc1" => Format::Avc(Boxes::parse(sd.get(94..)?)?.find(b"avcC")?.to_vec()),
            b"rle " => Format::Rle(short(sd, 90)? as i32),
            b"jpeg" | b"mjpa" => Format::Jpeg,
            b"apcn" | b"apch" | b"apcs" | b"apco" | b"ap4h" | b"ap4x" => {
                extra::format("prores", &[])?
            }
            b"cvid" => extra::format("cinepak", &[])?,
            b"SVQ1" => extra::format("svq1", &[])?,
            b"s263" => extra::format("h263", &[])?,
            b"png " | b"yuvs" | b"2vuy" => extra::fourcc(codec, &[])?,
            b"mp4v" => {
                let es = Boxes::parse(sd.get(94..)?)?.find(b"esds")?;
                let data = packet_audio::descriptor(es.get(4..)?, 3)?;
                let cfg = packet_audio::descriptor(data.get(3..)?, 4)?;
                if cfg.first() != Some(&0x20) {
                    return None;
                }
                extra::format("mpeg4video", packet_audio::descriptor(cfg.get(13..)?, 5)?)?
            }
            _ => return None,
        };
        for (i, m) in [65536, 0, 0, 0, 65536, 0, 0, 0, 1 << 30]
            .into_iter()
            .enumerate()
        {
            if be(tk, matrix + 4 * i)? != m {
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
        if matches!(codec, b"avc1" | b"hvc1" | b"hev1" | b"dvhe" | b"dvh1") {
            presentation(
                &st,
                &mut index,
                delay,
                matches!(codec, b"hvc1" | b"hev1" | b"dvhe" | b"dvh1"),
            )?;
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
        account(&index)?;
        video = Some((
            Spec {
                w,
                h,
                format,
                aspect,
            },
            index,
        ));
    }
    let (spec, index) = video?;
    Some(Layout {
        spec,
        index,
        audio,
        choices,
    })
}

fn text_index(md: &Boxes, scale: u32, mdat: (u64, u64)) -> Option<Index> {
    let st = md.group(b"minf")?.group(b"stbl")?;
    if st.find(b"stsd")?.get(12..16)? != b"tx3g" {
        return None;
    }
    entries(&st, scale, mdat, None)
}
pub(super) fn timed_text(
    f: &mut File,
    idx: &Index,
    stop: &std::sync::atomic::AtomicBool,
) -> Option<std::ffi::CString> {
    let scale = idx.scale;
    let mut cues = vec![];
    let mut total = 0usize;
    for (i, e) in idx.entries.iter().enumerate() {
        if stop.load(std::sync::atomic::Ordering::Relaxed) {
            return None;
        }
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

#[test]
fn signed_composition_offsets() {
    let mut index = Index {
        scale: 30,
        ..Default::default()
    };
    for i in 0..3 {
        index.add(i, 1, 1, i == 0).unwrap();
    }
    let mut ctts: Vec<u8> = [0x0100_0000u32, 3, 1, 0, 1, 1, 1, u32::MAX]
        .into_iter()
        .flat_map(u32::to_be_bytes)
        .collect();
    assert!(presentation(&Boxes(vec![(*b"ctts", &ctts)]), &mut index, 0, false).is_some());
    assert_eq!(index.composition, [0, 2, 1]);
    ctts[0] = 2;
    assert!(presentation(&Boxes(vec![(*b"ctts", &ctts)]), &mut index, 0, false).is_none());
    ctts[0] = 1;
    ctts[12..16].fill(255);
    assert!(presentation(&Boxes(vec![(*b"ctts", &ctts)]), &mut index, 0, false).is_none());
}

fn compatible_base(dv: &[u8]) -> bool {
    dv.len() >= 5
        && dv[3] & 1 == 1
        && matches!(dv[2] >> 1, 7 | 8)
        && matches!(dv[4] >> 4, 1 | 2 | 4 | 6)
}
#[test]
fn vision_base_profiles() {
    assert!(compatible_base(&[1, 0, 16, 5, 16]));
    assert!(!compatible_base(&[1, 0, 10, 5, 0]));
    assert!(!compatible_base(&[1, 0, 16, 4, 16]));
    assert!(!compatible_base(&[1, 0, 16, 5]));
}
