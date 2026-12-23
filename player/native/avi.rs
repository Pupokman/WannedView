// Classic RIFF AVI with idx1 offsets relative to movi. Reject OpenDML,
// multiple programs, edit lists and dropped frames before native playback.
use super::*;
fn le(b: &[u8], p: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(p..p + 4)?.try_into().ok()?))
}
fn short(b: &[u8], p: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(p..p + 2)?.try_into().ok()?))
}
fn chunks(mut b: &[u8]) -> Option<Vec<([u8; 4], &[u8])>> {
    let mut out = Vec::new();
    while !b.is_empty() {
        if out.len() >= 2048 {
            return None;
        }
        let n = le(b, 4)? as usize;
        out.push((b.get(..4)?.try_into().ok()?, b.get(8..8 + n)?));
        b = b.get(8 + n + (n & 1)..)?;
    }
    Some(out)
}
fn get<'a>(items: &[([u8; 4], &'a [u8])], id: &[u8; 4]) -> Option<&'a [u8]> {
    items.iter().find(|(k, _)| k == id).map(|v| v.1)
}
pub(super) fn parse(f: &mut File, len: u64) -> Option<Layout> {
    let mut tag = [0; 12];
    at(f, 0, &mut tag)?;
    if &tag[..4] != b"RIFF" || &tag[8..] != b"AVI " || le(&tag, 4)? as u64 + 8 != len {
        return None;
    }
    let (mut head, mut media, mut idx) = (None, None, None);
    let mut pos = 12;
    for _ in 0..128 {
        if pos == len {
            break;
        }
        at(f, pos, &mut tag[..8])?;
        let n = le(&tag, 4)? as u64;
        if pos + 8 + n > len {
            return None;
        }
        match &tag[..4] {
            b"LIST" => {
                if n < 4 {
                    return None;
                }
                at(f, pos + 8, &mut tag[8..])?;
                match &tag[8..] {
                    b"hdrl" if head.is_none() => head = Some(region(f, pos + 12, n - 4)?),
                    b"movi" if media.is_none() => media = Some((pos + 8, pos + 8 + n)),
                    b"INFO" => (),
                    _ => return None,
                }
            }
            b"idx1" if idx.is_none() => idx = Some(region(f, pos + 8, n)?),
            b"JUNK" => (),
            _ => return None,
        }
        pos += 8 + n + (n & 1);
    }
    if pos != len {
        return None;
    }
    let hd = chunks(head.as_deref()?)?;
    let avih = get(&hd, b"avih")?;
    let streams = le(avih, 24)? as usize;
    if !(1..=2).contains(&streams) {
        return None;
    }
    let mut spec = None;
    let mut frames = 0;
    let mut period = 0;
    let mut index = Index::default();
    let mut audio = None;
    let mut samples = 0;
    for (_, list) in hd
        .iter()
        .filter(|(k, b)| k == b"LIST" && b.starts_with(b"strl"))
    {
        let info = chunks(&list[4..])?;
        let h = get(&info, b"strh")?;
        let fmt = get(&info, b"strf")?;
        if le(h, 28)? != 0 || le(h, 8)? & 1 != 0 {
            return None;
        }
        let rate = le(h, 24)?;
        let unit = le(h, 20)?;
        if rate == 0 || unit == 0 {
            return None;
        }
        match h.get(..4)? {
            b"vids" if spec.is_none() => {
                if le(fmt, 0)? != 40 || short(fmt, 12)? != 1 {
                    return None;
                }
                let w = le(fmt, 4)? as i32;
                let height = le(fmt, 8)? as i32;
                let h = height.checked_abs()?;
                let bits = short(fmt, 14)?;
                let format = match fmt.get(16..20)? {
                    b"MJPG" | b"mjpg" if height > 0 => Format::Jpeg,
                    [0, 0, 0, 0] if matches!(bits, 24 | 32) => Format::Bitmap {
                        bytes: bits as usize / 8,
                        flip: height > 0,
                    },
                    _ => return None,
                };
                let mut aspect = w as f64 / h as f64;
                if let Some(props) = get(&info, b"vprp") {
                    let ratio = le(props, 20)?;
                    if ratio != 0 {
                        aspect = (ratio >> 16) as f64 / (ratio & 65535) as f64
                    }
                }
                spec = Some(Spec {
                    w,
                    h,
                    format,
                    aspect,
                });
                index.scale = rate;
                period = unit;
                frames = le(get(&info, b"strh")?, 32)? as usize;
            }
            b"auds" if audio.is_none() && spec.is_some() => {
                let channels = short(fmt, 2)?;
                let hz = le(fmt, 4)?;
                if short(fmt, 0)? != 1
                    || !(1..=2).contains(&channels)
                    || short(fmt, 14)? != 16
                    || short(fmt, 12)? != 2 * channels
                    || unit as u64 * hz as u64 != rate as u64
                {
                    return None;
                }
                samples = le(h, 32)? as u64;
                audio = Some((
                    Index {
                        scale: hz,
                        ..Index::default()
                    },
                    channels as u8,
                    Sound::Pcm(false),
                ));
            }
            _ => return None,
        }
    }
    if streams != 1 + usize::from(audio.is_some()) {
        return None;
    }
    let (base, end) = media?;
    let idx = idx?;
    if idx.len() % 16 != 0 || idx.len() / 16 > MAX_INDEX {
        return None;
    }
    let mut expected = base + 4;
    for row in idx.chunks_exact(16) {
        let p = base + le(row, 8)? as u64;
        let size = le(row, 12)?;
        expected = if p != expected {
            return None;
        } else {
            p + 8 + size as u64 + (size & 1) as u64
        };
        if expected > end {
            return None;
        }
        match &row[..4] {
            b"00dc" | b"00db" => index.add(p + 8, size, period, true)?,
            b"01wb" => {
                let (a, ch, _) = audio.as_mut()?;
                let align = *ch as u32 * 2;
                if size % align != 0 {
                    return None;
                }
                a.add(p + 8, size, size / align, true)?;
            }
            _ => return None,
        }
    }
    if expected != end || index.entries.len() != frames || frames != le(avih, 16)? as usize {
        return None;
    }
    if audio.as_ref().is_some_and(|(a, _, _)| a.end != samples) {
        return None;
    }
    Some(Layout {
        choices: Choices::default(),
        spec: spec?,
        index,
        audio,
    })
}
