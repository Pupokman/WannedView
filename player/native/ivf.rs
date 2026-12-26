// IVF has no seek table or sync flags. Rebuild reference frames from the start on seek.
use super::*;
pub(super) fn parse(file: &mut File, len: u64) -> Option<Layout> {
    let mut head = [0; 32];
    at(file, 0, &mut head)?;
    if &head[..8] != b"DKIF\x00\x00\x20\x00" {
        return None;
    }
    let codec = match &head[8..12] {
        b"VP90" => Format::Web(web::Codec::Vp9),
        b"VP80" => extra::format("vp8", &[])?,
        b"AV01" => Format::Web(web::Codec::Av1),
        _ => return None,
    };
    let w = u16::from_le_bytes(head[12..14].try_into().ok()?) as i32;
    let h = u16::from_le_bytes(head[14..16].try_into().ok()?) as i32;
    let rate = u32::from_le_bytes(head[16..20].try_into().ok()?);
    let step = u32::from_le_bytes(head[20..24].try_into().ok()?) as u64;
    if rate == 0 || step == 0 {
        return None;
    }
    let mut index = Index {
        scale: rate,
        ..Default::default()
    };
    let mut pos = 32;
    let mut start = None;
    while pos < len {
        let mut b = [0; 12];
        at(file, pos, &mut b)?;
        let size = u32::from_le_bytes(b[..4].try_into().ok()?);
        let stamp = u64::from_le_bytes(b[4..].try_into().ok()?);
        let tick = stamp
            .checked_sub(*start.get_or_insert(stamp))?
            .checked_mul(step)?;
        if size == 0
            || size as usize > MAX_PACKET
            || index.entries.len() >= MAX_INDEX
            || index.entries.last().is_some_and(|e| e.tick > tick)
        {
            return None;
        }
        pos += 12;
        index.entries.push(Entry {
            offset: pos,
            tick,
            size,
            key: pos == 44
                || matches!(&codec, Format::Extra(_)) && {
                    let mut typ = [0];
                    at(file, pos, &mut typ)?;
                    typ[0] & 1 == 0
                },
        });
        pos = pos.checked_add(size as u64)?;
        if pos > len {
            return None;
        }
    }
    let end = index.entries.last()?.tick;
    let delta = index
        .entries
        .iter()
        .rev()
        .nth(1)
        .map_or(step, |e| end - e.tick);
    index.end = end.checked_add(delta.max(1))?;
    Some(Layout {
        choices: Choices::default(),
        spec: Spec {
            w,
            h,
            aspect: w as f64 / h as f64,
            format: codec,
        },
        index,
        audio: None,
    })
}
