use super::*;
use std::io::Write;
fn chunk(out: &mut Vec<u8>, block: &[u8]) {
    out.extend_from_slice(&(block.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(b"IDAT");
    out.extend_from_slice(block);
    out.extend_from_slice(&crc32fast::hash(&out[start..]).to_be_bytes())
}
pub fn minimize_png(bytes: &[u8]) -> Res<Vec<u8>> {
    use flate2::{read::ZlibDecoder, write::ZlibEncoder, Compression};
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err("Нужен PNG".into());
    }
    let mut pos = 8;
    let mut start = None;
    let mut end = 0;
    let mut compressed = vec![];
    while pos + 12 <= bytes.len() {
        let n = u32::from_be_bytes(bytes[pos..pos + 4].try_into()?) as usize;
        let next = pos + 12 + n;
        if next > bytes.len() {
            return Err("Оборванный PNG".into());
        }
        let section = &bytes[pos + 4..next - 4];
        if crc32fast::hash(section) != u32::from_be_bytes(bytes[next - 4..next].try_into()?) {
            return Err("Ошибка CRC".into());
        }
        if &section[..4] == b"IDAT" {
            if end > 0 && pos != end {
                return Err("Нарушен порядок PNG".into());
            }
            start.get_or_insert(pos);
            end = next;
            compressed.extend_from_slice(&section[4..])
        }
        pos = next;
        if &section[..4] == b"IEND" {
            break;
        }
    }
    let start = start.ok_or("Нет пикселей PNG")?;
    let mut input = ZlibDecoder::new(compressed.as_slice()).take(640 * 1024 * 1024 + 1);
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::best());
    if std::io::copy(&mut input, &mut enc)? > 640 * 1024 * 1024 {
        return Err("Слишком большой PNG".into());
    }
    let data = enc.finish()?;
    let mut out = bytes[..start].to_vec();
    chunk(&mut out, &data);
    out.extend_from_slice(&bytes[end..]);
    if out.len() >= bytes.len() {
        return Err("Файл уже достаточно сжат".into());
    }
    if image::load_from_memory(bytes)?.into_rgba8() != image::load_from_memory(&out)?.into_rgba8() {
        return Err("Проверка пикселей не прошла".into());
    }
    Ok(out)
}
// Write to a sibling, verify source, create a unique recovery copy, then replace.
pub fn commit(path: &Path, before: &[u8], after: &[u8]) -> Res<PathBuf> {
    if after.is_empty() || fs::symlink_metadata(path)?.file_type().is_symlink() {
        return Err("Замена не разрешена".into());
    }
    let id = format!(
        "{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)?
            .as_nanos()
    );
    let tmp = path.with_file_name(format!(".wvp-{id}.tmp"));
    let mut backup = path.as_os_str().to_owned();
    backup.push(format!(".{id}.bak"));
    let backup = PathBuf::from(backup);
    let mut file = fs::File::create_new(&tmp)?;
    let result = (|| -> Res<()> {
        file.write_all(after)?;
        file.sync_all()?;
        drop(file);
        if fs::read(path)? != before {
            return Err("Файл изменился на диске".into());
        }
        let mut b = fs::File::create_new(&backup)?;
        b.write_all(before)?;
        b.sync_all()?;
        drop(b);
        fs::rename(&tmp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result?;
    Ok(backup)
}
#[test]
fn recovery() {
    let p = std::env::temp_dir().join(format!("test-wvp-{}.test", std::process::id()));
    fs::write(&p, b"first").unwrap();
    assert!(commit(&p, b"old", b"second").is_err());
    let q = commit(&p, b"first", b"second").unwrap();
    assert_eq!(fs::read(&q).unwrap(), b"first");
    assert_eq!(fs::read(&p).unwrap(), b"second");
    fs::remove_file(p).unwrap();
    fs::remove_file(q).unwrap();
}
#[test]
fn compression() {
    use image::ImageEncoder;
    let mut b = vec![];
    let data = vec![125; 512 * 512 * 4];
    image::codecs::png::PngEncoder::new_with_quality(
        &mut b,
        image::codecs::png::CompressionType::Fast,
        image::codecs::png::FilterType::NoFilter,
    )
    .write_image(&data, 512, 512, image::ExtendedColorType::Rgba8)
    .unwrap();
    let out = minimize_png(&b).unwrap();
    assert!(out.len() < b.len());
    assert_eq!(
        &image::load_from_memory(&out)
            .unwrap()
            .into_rgba8()
            .into_raw(),
        &data
    )
}
