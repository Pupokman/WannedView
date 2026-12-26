mod direct_jpeg;
mod legacy_images;
mod quick;
pub use quick::{disk_epoch, quick_view, remove_views};
mod scan_png;
mod scan_bmp;
mod stream;
#[cfg(windows)]
mod wic;
pub use stream::{display, load_frame};
mod fast;
pub use fast::*;
mod storage;
pub use storage::*;
mod axaml;
pub use axaml::axaml;
mod motion;
pub use motion::*;
mod extra;
pub use extra::*;
use image::{
    AnimationDecoder, DynamicImage, ImageDecoder, ImageFormat as F, ImageReader, RgbaImage,
};
use std::{
    collections::VecDeque,
    fs,
    io::{Cursor, Read},
    path::{Path, PathBuf},
    sync::{mpsc::SyncSender, Arc},
    time::SystemTime,
};
pub type Res<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
pub const EXT:&str="wbmp thm b64 mdc fpx pcd flif cut emf wmf wpg pcx xbm xpm jpg jpeg jfif jpe png apng webp gif bmp dib ico tga tif tiff dds exr hdr ppm pbm pgm pam pnm qoi ff farbfeld psd psb xcf svg svgz jxl avif heic heif hif jp2 j2k jpf 3fr srf srw x3f dcr erf kdc mef mos mrw nrw crw raw dng arw cr2 cr3 nef raf rw2 orf pef";
pub fn ext(p: &Path) -> String {
    p.extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase()
}
pub fn supported(p: &Path) -> bool {
    let e = ext(p);
    EXT.split_ascii_whitespace().any(|x| x == e)
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Item {
    pub path: PathBuf,
    pub entry: Option<(usize, String)>,
}
impl Item {
    pub fn file(path: PathBuf) -> Self {
        Self { path, entry: None }
    }
    pub fn name(&self) -> String {
        self.entry.as_ref().map(|e| e.1.clone()).unwrap_or_else(|| {
            self.path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        })
    }
    pub fn data(&self) -> Res<Vec<u8>> {
        let f = fs::File::open(&self.path)?;
        let mut data = vec![];
        const LIMIT: u64 = 384 * 1024 * 1024;
        if let Some((idx, name)) = &self.entry {
            if packed(&self.path) {
                return extra::seven(&self.path, Some(name));
            }
            let mut z = zip::ZipArchive::new(f)?;
            let item = z.by_index(*idx)?;
            if item.name() != name || item.size() > LIMIT {
                return Err("Архив изменился или файл слишком большой".into());
            }
            item.take(LIMIT + 1).read_to_end(&mut data)?;
        } else {
            let n = f.metadata()?.len();
            if n > LIMIT {
                return Err("Файл больше 384 МиБ".into());
            }
            data.try_reserve_exact(n as usize)?;
            f.take(LIMIT + 1).read_to_end(&mut data)?;
        }
        if data.len() as u64 > LIMIT {
            return Err("Превышен размер файла".into());
        }
        Ok(data)
    }
    pub fn stamp(&self) -> Option<(SystemTime, u64)> {
        let m = self.path.metadata().ok()?;
        Some((m.modified().ok()?, m.len()))
    }
}
pub fn archive(p: &Path) -> bool {
    packed(p) || matches!(ext(p).as_str(), "zip" | "cbz" | "livp")
}
fn natural(a: &[u8], b: &[u8]) -> std::cmp::Ordering {
    let (mut x, mut y) = (a, b);
    while !x.is_empty() && !y.is_empty() {
        if x[0].is_ascii_digit() && y[0].is_ascii_digit() {
            let l = x.iter().take_while(|v| v.is_ascii_digit()).count();
            let r = y.iter().take_while(|v| v.is_ascii_digit()).count();
            let p = &x[..l];
            let q = &y[..r];
            let p = &p[p.iter().take_while(|v| **v == 48).count()..];
            let q = &q[q.iter().take_while(|v| **v == 48).count()..];
            let order = p.len().cmp(&q.len()).then(p.cmp(q));
            if !order.is_eq() {
                return order;
            }
            x = &x[l..];
            y = &y[r..];
        } else {
            let o = x[0].cmp(&y[0]);
            if !o.is_eq() {
                return o;
            }
            x = &x[1..];
            y = &y[1..]
        }
    }
    x.len().cmp(&y.len()).then(a.cmp(b))
}
pub fn list(path: &Path) -> Res<Vec<Item>> {
    let mut out = vec![];
    if packed(path) && path.is_file() {
        for (idx, line) in String::from_utf8(extra::seven(path, None)?)?
            .lines()
            .enumerate()
        {
            if let Some(n) = line.strip_prefix("Path = ") {
                if supported(Path::new(n)) {
                    out.push(Item {
                        path: path.into(),
                        entry: Some((idx, n.into())),
                    })
                }
            }
        }
    } else if archive(path) && path.is_file() {
        let mut z = zip::ZipArchive::new(fs::File::open(path)?)?;
        for i in 0..z.len() {
            if let Ok(f) = z.by_index_raw(i) {
                if !f.is_dir() && supported(Path::new(f.name())) {
                    out.push(Item {
                        path: path.into(),
                        entry: Some((i, f.name().into())),
                    })
                }
            }
        }
    } else {
        let folder = if path.is_dir() {
            path
        } else {
            path.parent().ok_or("Нет папки")?
        };
        for f in fs::read_dir(folder)?.flatten() {
            let p = f.path();
            if supported(&p) && !f.file_type()?.is_dir() {
                out.push(Item::file(p))
            }
        }
    }
    let mut keys = out
        .into_iter()
        .map(|i| (i.name().to_lowercase(), i))
        .collect::<Vec<_>>();
    keys.sort_by(|a, b| natural(a.0.as_bytes(), b.0.as_bytes()));
    Ok(keys.into_iter().map(|(_, i)| i).collect())
}
pub fn check(w: u32, h: u32) -> Res<()> {
    if w == 0 || h == 0 || w > 65535 || h > 65535 || w as u64 * h as u64 > 100_000_000 {
        Err("Недопустимый размер или больше 100 Мп".into())
    } else {
        Ok(())
    }
}
pub struct Pic {
    pub source: Option<(u32, u32)>,
    pub buf: RgbaImage,
    pub anim: bool,
    pub delay: u32,
}
pub fn still(buf: RgbaImage) -> Pic {
    Pic {
        source: None,
        buf,
        anim: false,
        delay: 0,
    }
}
fn native(data: &[u8], e: &str) -> Res<Pic> {
    match e {
        "svg" => {
            let mut opt = resvg::usvg::Options::default();
            if data.windows(5).any(|x| x == b"<text") {
                opt.fontdb_mut().load_system_fonts();
            }
            let tree = resvg::usvg::Tree::from_data(&data, &opt)?;
            let sz = tree.size().to_int_size();
            let (w, h) = (sz.width(), sz.height());
            check(w, h)?;
            let mut pix = resvg::tiny_skia::Pixmap::new(w, h).ok_or("SVG")?;
            resvg::render(
                &tree,
                resvg::tiny_skia::Transform::identity(),
                &mut pix.as_mut(),
            );
            let mut raw = pix.take();
            for p in raw.chunks_exact_mut(4) {
                let a = p[3] as u32;
                if a != 0 && a != 255 {
                    for v in &mut p[..3] {
                        *v = ((*v as u32 * 255 + a / 2) / a).min(255) as u8
                    }
                }
            }
            return Ok(still(RgbaImage::from_raw(w, h, raw).ok_or("SVG")?));
        }
        "jxl" => {
            let doc = jxl_oxide::JxlImage::read_with_defaults(Cursor::new(&data))?;
            check(doc.width(), doc.height())?;
            let frame = doc.render_frame(0)?;
            let mut stream = frame.stream();
            let (w, h, c) = (stream.width(), stream.height(), stream.channels() as usize);
            check(w, h)?;
            if !(1..=4).contains(&c) {
                return Err("JXL".into());
            }
            let mut raw = vec![0u8; w as usize * h as usize * c];
            stream.write_to_buffer(&mut raw);
            if c == 4 {
                return Ok(still(RgbaImage::from_raw(w, h, raw).ok_or("JXL")?));
            }
            let mut out = RgbaImage::new(w, h);
            for (p, s) in out.pixels_mut().zip(raw.chunks_exact(c)) {
                p.0 = match s {
                    [v] => [*v, *v, *v, 255],
                    [v, a] => [*v, *v, *v, *a],
                    [r, g, b] => [*r, *g, *b, 255],
                    [r, g, b, a] => [*r, *g, *b, *a],
                    _ => unreachable!(),
                }
            }
            return Ok(still(out));
        }
        _ => (),
    }
    let fmt = image::guess_format(&data)
        .ok()
        .or_else(|| F::from_extension(&e))
        .ok_or("Неизвестный формат")?;
    if fmt == F::Png && data.len()<=16<<20 {
        if let Some(mut r)=scan_png::Rows::new(data) {
            return stream::picture(r.w,r.h,r.channels,&mut r,false,(0,0),&||false);
        }
    }
    if fmt == F::Bmp {
        if let Ok(pic)=scan_bmp::decode(&mut Cursor::new(data),data.len() as u64,&||false){return Ok(pic)}
    }
    if fmt == F::Jpeg {
        if let Ok(p) = direct_jpeg::decode(data, None) {
            return Ok(p);
        }
    }
    let mut lim = image::Limits::default();
    lim.max_alloc = Some(640 * 1024 * 1024);
    lim.max_image_width = Some(65535);
    lim.max_image_height = Some(65535);
    let mut reader = ImageReader::with_format(Cursor::new(&data), fmt);
    reader.limits(lim);
    let mut decoder = reader.into_decoder()?;
    let (w, h) = decoder.dimensions();
    check(w, h)?;
    let anim = match fmt {
        F::Gif => true,
        F::WebP => data.get(12..16) == Some(b"VP8X") && data.get(20).is_some_and(|v| v & 2 != 0),
        F::Png => data
            .windows(4)
            .take(65536)
            .take_while(|x| *x != b"IDAT")
            .any(|x| x == b"acTL"),
        _ => false,
    };
    if anim {
        let mut iter = frames(&data)?;
        return to_pic(iter.next().ok_or("Нет кадров")??);
    }
    let orientation = decoder.orientation().ok();
    let mut img = DynamicImage::from_decoder(decoder)?;
    if let Some(o) = orientation {
        img.apply_orientation(o)
    }
    Ok(still(img.into_rgba8()))
}
fn frames(data: &[u8]) -> Res<image::Frames<'_>> {
    let cur = Cursor::new(data);
    use image::codecs::{gif::GifDecoder, png::PngDecoder, webp::WebPDecoder};
    Ok(match image::guess_format(data)? {
        F::Gif => GifDecoder::new(cur)?.into_frames(),
        F::WebP => WebPDecoder::new(cur)?.into_frames(),
        F::Png => PngDecoder::new(cur)?.apng()?.into_frames(),
        _ => return Err("Нет анимации".into()),
    })
}
fn to_pic(frame: image::Frame) -> Res<Pic> {
    let (n, d) = frame.delay().numer_denom_ms();
    Ok(Pic {
        source: None,
        buf: frame.into_buffer(),
        anim: true,
        delay: (n / d.max(1)).clamp(15, 60000),
    })
}
pub fn play(item: Item, tx: SyncSender<Arc<Pic>>) -> Res<()> {
    let raw = item.data()?;
    let data = if ext(Path::new(&item.name())) == "b64" {
        decode64(&raw)?
    } else {
        raw
    };
    let mut first = true;
    loop {
        let mut count = 0;
        for f in frames(&data)? {
            let frame = f?;
            count += 1;
            if first {
                first = false;
                continue;
            }
            if tx.send(Arc::new(to_pic(frame)?)).is_err() {
                return Ok(());
            }
        }
        if count < 2 {
            return Ok(());
        }
    }
}
#[derive(Default)]
pub struct Cache(VecDeque<(Item, (SystemTime, u64), Arc<Pic>)>);
impl Cache {
    pub const fn empty() -> Self {
        Self(VecDeque::new())
    }
    pub fn get(&mut self, k: &Item) -> Option<Arc<Pic>> {
        let index = self.0.iter().position(|v| v.0 == *k)?;
        let v = self.0.remove(index)?;
        if k.stamp() != Some(v.1) {
            return None;
        }
        let r = v.2.clone();
        self.0.push_front(v);
        Some(r)
    }
    pub fn put(&mut self, k: Item, stamp: Option<(SystemTime, u64)>, v: Arc<Pic>) {
        let Some(stamp) = stamp else { return };
        if v.anim || v.buf.len() > 32 << 20 {
            return;
        }
        self.0.retain(|x| x.0 != k);
        self.0.push_front((k, stamp, v));
        let budget = (self.0[0].2.buf.len() * 5).clamp(12 << 20, 32 << 20);
        while self.0.len() > 32 || self.0.iter().map(|v| v.2.buf.len()).sum::<usize>() > budget {
            self.0.pop_back();
        }
    }
    pub fn clear(&mut self) {
        self.0.clear()
    }
}
pub fn read(item: &Item) -> Res<Pic> {
    let mut data = item.data()?;
    let mut suffix = ext(Path::new(&item.name()));
    if suffix == "b64" {
        data = decode64(&data)?;
        suffix.clear();
    }
    let brand = data.get(8..12);
    if data.get(4..8) == Some(b"ftyp") {
        match brand {
            Some(b"avif" | b"avis") => suffix = "avif".into(),
            Some(b"heic" | b"heix" | b"hevc" | b"hevx" | b"mif1" | b"msf1") => {
                suffix = "heic".into()
            }
            _ => {}
        }
    } else if data.starts_with(b"8BPS") {
        suffix = if data.get(5) == Some(&2) {
            "psb"
        } else {
            "psd"
        }
        .into()
    } else if data.starts_with(b"\xff\x0a") || data.get(4..8) == Some(b"JXL ") {
        suffix = "jxl".into()
    } else if data.get(4..8) == Some(b"jP  ") {
        suffix = "jp2".into()
    } else if data.starts_with(b"gimp xcf ") {
        suffix = "xcf".into()
    } else if data.starts_with(b"II*\0") && data.get(8..10) == Some(b"CR") {
        suffix = "cr2".into()
    } else if matches!(
        image::guess_format(&data),
        Ok(F::Png | F::Jpeg | F::Gif | F::WebP | F::Bmp | F::Ico)
    ) {
        suffix.clear()
    } else if data.starts_with(b"<")
        && data
            .iter()
            .take(2048)
            .copied()
            .collect::<Vec<_>>()
            .windows(4)
            .any(|w| w == b"<svg")
    {
        suffix = "svg".into()
    }
    if matches!(suffix.as_str(), "psd" | "psb") {
        if let Ok(pic) = quick::composite(&data) {
            return Ok(pic);
        }
    }
    #[cfg(windows)]
    if matches!(suffix.as_str(), "avif" | "heic" | "heif" | "hif")
        && data.get(8..12) != Some(b"avis")
    {
        if let Ok(pic) = wic::decode(&mut data) {
            return Ok(pic);
        }
    }
    let id = match suffix.as_str() {
        "thm" => return native(&data, "jpg").or_else(|_| codec(data, "JPEG")),
        "mdc" => "DNG",
        "wbmp" => return stream::wbmp(&data),
        "fpx" => "FPX",
        "pcd" => "PCD",
        "flif" => "FLIF",
        "cut" => "CUT",
        "emf" => "EMF",
        "wmf" => "WMF",
        "wpg" => "WPG",
        "pcx" => return pcx(&data).or_else(|_| codec(data, "PCX")),
        "xbm" => return legacy_images::xbm(&data).or_else(|_| codec(data, "XBM")),
        "xpm" => return legacy_images::xpm(&data).or_else(|_| codec(data, "XPM")),
        "dib" => return legacy_images::dib(&data).or_else(|_| codec(data, "DIB")),
        "avif" => "AVIF",
        "heic" | "heif" | "hif" => "HEIC",
        "jp2" | "jpf" => "JP2",
        "j2k" => "J2K",
        "psd" => "PSD",
        "psb" => "PSB",
        "xcf" => "XCF",
        "svgz" => return native(&data, "svg").or_else(|_| codec(data, "SVGZ")),
        "3fr" | "srf" | "srw" | "x3f" | "dcr" | "erf" | "kdc" | "mef" | "mos" | "mrw" | "nrw"
        | "crw" | "raw" | "dng" | "arw" | "cr2" | "cr3" | "nef" | "raf" | "rw2" | "orf" | "pef" => {
            "DNG"
        }
        _ => {
            return match std::panic::catch_unwind(|| native(&data, &suffix))
                .unwrap_or_else(|_| Err("Ошибка декодера".into()))
            {
                Ok(v) => Ok(v),
                Err(e) => match suffix.as_str() {
                    "psd" | "jxl" | "tiff" | "tif" | "dds" | "exr" | "bmp" | "ico" | "hdr"
                    | "tga" => codec(data, &suffix.to_uppercase()).or(Err(e)),
                    _ => Err(e),
                },
            }
        }
    };
    codec(data, id)
}
fn codec(data: Vec<u8>, id: &str) -> Res<Pic> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let root = std::env::current_exe()?.parent().unwrap().join("Codecs");
    let mut cmd = Command::new(root.join(if cfg!(windows) {
        "magick.exe"
    } else {
        "magick"
    }));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let mut child = cmd
        .current_dir(&root)
        .env("MAGICK_CONFIGURE_PATH", &root)
        .env("OMP_NUM_THREADS", "2")
        .args([
            "-quiet",
            &format!("{id}:-[0]"),
            "-auto-orient",
            "-colorspace",
            "sRGB",
            "-strip",
            "-depth",
            "8",
            "-define",
            "png:compression-level=0",
            "PNG32:-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut input = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || input.write_all(&data));
    let mut out = Vec::new();
    let read = child
        .stdout
        .take()
        .unwrap()
        .take(410_000_001)
        .read_to_end(&mut out);
    if out.len() > 410_000_000 || read.is_err() {
        let _ = child.kill();
    }
    let ok = child.wait()?.success();
    let _ = writer.join();
    read?;
    if !ok || out.len() < 24 || out.len() > 410_000_000 {
        return Err(format!(
            "Не удалось прочитать {id}. Проверьте файл и поддержку модели камеры."
        )
        .into());
    }
    check(
        u32::from_be_bytes(out[16..20].try_into()?),
        u32::from_be_bytes(out[20..24].try_into()?),
    )?;
    Ok(still(
        image::load_from_memory_with_format(&out, F::Png)?.into_rgba8(),
    ))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn order() {
        assert!(natural(b"test9.png", b"test10.png").is_lt());
        assert!(natural(b"0", b"1").is_lt());
    }
    #[test]
    fn cache() {
        let dir = std::env::temp_dir().join(format!("wvp-check-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let mut c = Cache::default();
        for i in 0..40 {
            let p = dir.join(format!("{i}.png"));
            fs::write(&p, b"test").unwrap();
            let k = Item::file(p);
            c.put(k.clone(), k.stamp(), Arc::new(still(RgbaImage::new(5, 2))))
        }
        assert_eq!(c.0.len(), 32);
        let k = Item::file(dir.join("39.png"));
        assert!(c.get(&k).is_some());
        fs::write(&k.path, b"new longer data").unwrap();
        assert!(c.get(&k).is_none());
        fs::remove_dir_all(dir).unwrap()
    }
    #[test]
    fn limits() {
        assert!(check(0, 1).is_err());
        assert!(check(65535, 65535).is_err());
        assert!(check(8192, 8192).is_ok());
    }
    #[test]
    fn bad() {
        assert!(read(&Item::file(PathBuf::from("missing.png"))).is_err())
    }
}
mod catalog;
pub use catalog::COMMANDS;
pub fn commands(query: &str) -> Vec<usize> {
    let normalize = |s: &str| s.to_lowercase().replace('ё', "е");
    let q = normalize(query);
    let q = q.trim();
    if q.is_empty() {
        return (0..COMMANDS.len()).collect();
    }
    let mut hits = Vec::new();
    for (i, (en, _, ru)) in COMMANDS.iter().enumerate() {
        let en = normalize(en);
        let ru = normalize(ru);
        if q.split_whitespace()
            .all(|word| en.contains(word) || ru.contains(word))
        {
            let rank = if en == q || ru == q {
                0
            } else if en.starts_with(q) || ru.starts_with(q) {
                1
            } else {
                2
            };
            hits.push((rank, i));
        }
    }
    hits.sort_unstable();
    hits.into_iter().map(|(_, i)| i).collect()
}
#[test]
fn command_search() {
    let mut ids = std::collections::HashSet::new();
    for &(en, id, ru) in COMMANDS {
        assert!(ids.insert(id) && !ru.is_empty() && !en.is_empty());
        for label in [en, ru] {
            assert!(commands(label).iter().any(|&i| COMMANDS[i].1 == id));
        }
    }
    for (q, id) in [
        ("проводник", 191),
        ("PNG сжАть", 193),
        ("open file", 1),
        ("вперед на 100", 242),
    ] {
        assert_eq!(COMMANDS[commands(q)[0]].1, id);
    }
    assert!(commands("不存在").is_empty());
}
#[cfg(test)]
mod translation_check {
    #[test]
    fn translations() {
        for line in include_str!("labels.tsv").lines() {
            let row = line.split('\t').collect::<Vec<_>>();
            assert_eq!(row.len(), 3);
            assert!(row[1].parse::<usize>().is_ok() && !row[2].is_empty());
        }
    }
}
pub mod shell;
