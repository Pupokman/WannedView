use std::{ffi::CString, path::Path};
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
            .filter(|p| {
                p.file_stem() != path.file_stem()
                    && p.extension()
                        .is_some_and(|e| matches!(e.to_str(), Some("srt" | "vtt" | "ass" | "ssa")))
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
        if meta.len() > 8 << 20 || meta.len() > budget {
            continue;
        }
        budget -= meta.len();
        let Ok(raw) = std::fs::read_to_string(&p) else {
            continue;
        };
        let text = if matches!(p.extension().and_then(|e| e.to_str()), Some("srt" | "vtt")) {
            convert(raw.trim_start_matches('\u{feff}'))
        } else {
            raw
        };
        if let Ok(text) = CString::new(text) {
            list.push((p.file_name().unwrap().to_string_lossy().into_owned(), text))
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
