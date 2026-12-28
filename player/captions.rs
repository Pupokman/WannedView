use std::{
    ffi::CString,
    io::{self, Read},
    path::Path,
};

const MAX_TEXT: usize = 8 << 20;

/// An explicit BOM takes precedence over legacy fallback. WebVTT and M3U8
/// always require UTF-8, including when their extension uses mixed case.
pub(crate) fn read_text(path: &Path) -> io::Result<String> {
    use encoding_rs::{Encoding, UTF_8, WINDOWS_1251};

    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_TEXT as u64 + 1)
        .read_to_end(&mut bytes)?;
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid text encoding");
    if bytes.len() > MAX_TEXT {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "text too large"));
    }
    let legacy = path.extension().is_some_and(|ext| {
        ["srt", "ass", "ssa", "m3u"]
            .iter()
            .any(|e| ext.eq_ignore_ascii_case(e))
    });
    let text = if let Some((encoding, skip)) = Encoding::for_bom(&bytes) {
        if !legacy && encoding != UTF_8 {
            return Err(invalid());
        }
        encoding
            .decode_without_bom_handling_and_without_replacement(&bytes[skip..])
            .ok_or_else(invalid)?
            .into_owned()
    } else {
        match String::from_utf8(bytes) {
            Ok(s) => s,
            Err(e) if legacy => WINDOWS_1251
                .decode_without_bom_handling_and_without_replacement(e.as_bytes())
                .ok_or_else(invalid)?
                .into_owned(),
            Err(_) => return Err(invalid()),
        }
    };
    if text.len() > MAX_TEXT || text.contains('\0') {
        return Err(invalid());
    }
    Ok(text)
}

fn time(s: &str) -> Option<String> {
    let s = s.split_whitespace().next()?;
    let normalized = if s.matches(':').count() == 1 {
        format!("0:{s}")
    } else {
        s.to_string()
    };
    let mut it = normalized
        .split([':', ',', '.'])
        .map(|n| n.parse::<u32>().ok());
    let (h, m, s, ms) = (it.next()??, it.next()??, it.next()??, it.next()??);
    if m >= 60 || s >= 60 || ms >= 1000 || h > 999 {
        return None;
    }
    Some(format!("{h}:{m:02}:{s:02}.{:02}", ms / 10))
}
fn convert(s: &str) -> String {
    let mut out=String::from("[Script Info]\nScriptType: v4.00+\nPlayResX: 1280\nPlayResY: 720\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\nStyle: Default,Arial,40,&H00FFFFFF,&H00FFFFFF,&H00000000,&H70000000,0,0,0,0,100,100,0,0,1,2,1,2,20,20,52,1\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n");
    for block in s.replace("\r\n", "\n").split("\n\n") {
        let mut lines = block.lines();
        let Some((a, b)) = lines.find_map(|l| l.split_once("-->")) else {
            continue;
        };
        if let (Some(a), Some(b)) = (time(a.trim()), time(b.trim())) {
            let line = lines
                .collect::<Vec<_>>()
                .join("\\N")
                .replace(['{', '}'], "");
            out.push_str(&format!("Dialogue: 0,{a},{b},Default,,0,0,0,,{line}\n"));
        }
    }
    out
}
fn stamp(ms: u64) -> String {
    format!(
        "{}:{:02}:{:02}.{:02}",
        ms / 3600000,
        ms / 60000 % 60,
        ms / 1000 % 60,
        ms / 10 % 100
    )
}
fn clean(s: &str) -> String {
    s.replace(['\0', '\r', '{', '}'], "").replace('\n', "\\N")
}
pub(crate) fn embedded(
    codec: &[u8],
    header: &[u8],
    cues: Vec<(u64, u64, Vec<u8>)>,
    origin: u64,
) -> Option<CString> {
    use std::fmt::Write;
    let styled = matches!(codec, b"S_TEXT/ASS" | b"S_TEXT/SSA");
    let mut out = if styled && header.windows(8).any(|b| b == b"[Events]") {
        format!(
            "{}\n",
            String::from_utf8_lossy(header).trim_end_matches('\0')
        )
    } else {
        convert("")
    };
    let base = out.len();
    for (i, (start, len, bytes)) in cues.iter().enumerate() {
        let end = if *len == 0 {
            cues.get(i + 1).map_or(start.saturating_add(4000), |x| x.0)
        } else {
            start.saturating_add(*len)
        };
        if end <= origin || end <= *start || end - origin > 3600000000 {
            continue;
        }
        let a = stamp(start.saturating_sub(origin));
        let b = stamp(end - origin);
        let raw = String::from_utf8_lossy(bytes);
        if styled {
            let mut split = raw.splitn(3, ',');
            let _ = split.next();
            let Some(layer) = split.next() else { continue };
            let Some(rest) = split.next() else { continue };
            if rest.matches(',').count() < 6 {
                continue;
            }
            let layer = layer.parse::<u16>().unwrap_or(0);
            let _ = writeln!(
                out,
                "Dialogue: {layer},{a},{b},{}",
                rest.replace(['\r', '\n', '\0'], "")
            );
        } else {
            let text = if codec.starts_with(b"D_WEBVTT") {
                raw.splitn(3, '\n').nth(2).unwrap_or(&raw)
            } else {
                &raw
            };
            let text = clean(text.trim());
            if !text.is_empty() {
                let _ = writeln!(out, "Dialogue: 0,{a},{b},Default,,0,0,0,,{text}");
            }
        }
        if out.len() > 12 << 20 {
            return None;
        }
    }
    if out.len() == base {
        return None;
    }
    CString::new(out).ok()
}
pub fn is_subtitle(path: &Path) -> bool {
    path.extension().is_some_and(|e| {
        ["srt", "vtt", "ssa", "ass"]
            .iter()
            .any(|x| e.eq_ignore_ascii_case(x))
    })
}
pub fn one(path: &Path) -> Option<(String, CString)> {
    if !is_subtitle(path) || !path.is_file() {
        return None;
    }
    let raw = read_text(path).ok()?;
    if raw.trim().is_empty() {
        return None;
    }
    let ext = path.extension()?;
    let text = if ext.eq_ignore_ascii_case("srt") || ext.eq_ignore_ascii_case("vtt") {
        let lines = convert(&raw);
        if !lines.contains("Dialogue:") {
            return None;
        }
        lines
    } else {
        raw
    };
    Some((
        path.file_name()?.to_string_lossy().into_owned(),
        CString::new(text).ok()?,
    ))
}
pub fn external(path: &Path) -> Vec<(String, CString)> {
    let mut list = vec![];
    let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
        return list;
    };
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut paths: Vec<_> = ["ass", "ssa", "srt", "vtt"]
        .iter()
        .map(|e| path.with_extension(e))
        .collect();
    if let Ok(items) = std::fs::read_dir(parent) {
        let prefix = format!("{stem}.");
        let mut extra: Vec<_> = items
            .take(2048)
            .flatten()
            .filter(|p| p.file_name().to_string_lossy().starts_with(&prefix))
            .map(|p| p.path())
            .filter(|p| is_subtitle(p))
            // On case-sensitive file systems a plain Movie.SRT may not
            // have been found by the lower-case Movie.srt lookup above.
            .filter(|p| {
                p.file_stem() != path.file_stem()
                    || p.extension()
                        .is_some_and(|ext| !p.with_extension(ext.to_ascii_lowercase()).is_file())
            })
            .take(16)
            .collect();
        extra.sort();
        paths.extend(extra);
    }
    let mut budget = 12 << 20;
    for p in paths {
        if !p.is_file() {
            continue;
        }
        let Ok(meta) = p.metadata() else { continue };
        if meta.len() > MAX_TEXT as u64 || meta.len() > budget {
            continue;
        }
        budget -= meta.len();
        if let Some(track) = one(&p) {
            list.push(track)
        }
    }
    list
}
#[test]
fn embedded_time() {
    let s = embedded(
        b"S_TEXT/UTF8",
        &[],
        vec![(1100, 1300, "Один\nДва".as_bytes().to_vec())],
        100,
    )
    .unwrap();
    assert!(s
        .to_str()
        .unwrap()
        .contains("0:00:01.00,0:00:02.30,Default,,0,0,0,,Один\\NДва"));
    assert!(embedded(b"S_TEXT/UTF8", &[], vec![(0, 300, vec![65])], 400).is_none());
    assert!(convert("WEBVTT\n\n00:03.000 --> 00:05.020 align:start\nhi")
        .contains("0:00:03.00,0:00:05.02"));
}
#[test]
fn russian() {
    assert!(
        convert("1\r\n00:00:01,250 --> 00:01:02,500\r\nПривет\r\nМир")
            .contains("0:00:01.25,0:01:02.50,Default,,0,0,0,,Привет\\NМир")
    )
}

#[test]
fn external_text_encodings() -> io::Result<()> {
    use std::fs;
    let dir = std::env::temp_dir().join(format!("wv-text-{}", std::process::id()));
    fs::create_dir(&dir)?;
    let cp1251 = b"\xCF\xF0\xE8\xE2\xE5\xF2";
    let utf16_le: Vec<_> = "\u{feff}Привет 🎬"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let utf16_be: Vec<_> = "\u{feff}Привет 🎬"
        .encode_utf16()
        .flat_map(u16::to_be_bytes)
        .collect();
    for ext in ["SrT", "ASS", "SsA", "M3U", "VtT", "m3U8"] {
        let path = dir.join("film").with_extension(ext);
        for text in ["Привет", "\u{feff}Привет"] {
            fs::write(&path, text)?;
            assert_eq!(read_text(&path)?, "Привет");
        }
        for (bytes, expected) in [
            (cp1251.as_slice(), "Привет"),
            (utf16_le.as_slice(), "Привет 🎬"),
            (utf16_be.as_slice(), "Привет 🎬"),
        ] {
            fs::write(&path, bytes)?;
            if matches!(ext, "VtT" | "m3U8") {
                assert_eq!(
                    read_text(&path).unwrap_err().kind(),
                    io::ErrorKind::InvalidData
                );
            } else {
                assert_eq!(read_text(&path)?, expected);
            }
        }
        for bad in [
            &b"abc\0def"[..],
            b"\xef\xbb\xbf\xff",
            b"\xff\xfeA",
            b"\xff\xfe\x00\xd8",
            b"\xfe\xff\x00\x00",
        ] {
            fs::write(&path, bad)?;
            assert_eq!(
                read_text(&path).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
        fs::remove_file(path)?;
    }
    let srt = dir.join("film.SRT");
    let ass = dir.join("film.ru.AsS");
    fs::write(
        &srt,
        [b"1\n00:00:01,000 --> 00:00:03,000\n".as_slice(), cp1251].concat(),
    )?;
    fs::write(&ass, utf16_be)?;
    let tracks = external(&dir.join("film.mkv"));
    assert_eq!(tracks.len(), 2);
    assert!(tracks
        .iter()
        .all(|(_, text)| text.to_str().unwrap().contains("Привет")));
    fs::write(&srt, vec![b'x'; MAX_TEXT + 1])?;
    assert_eq!(
        read_text(&srt).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    fs::remove_file(srt)?;
    fs::remove_file(ass)?;
    fs::remove_dir(dir)
}
