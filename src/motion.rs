use super::*;
// Keep only the ISO BMFF boxes belonging to the embedded movie, excluding vendor trailers.
fn movie_end(b: &[u8]) -> Option<usize> {
    let (mut at, mut meta, mut media) = (0usize, false, false);
    while b.len() - at >= 8 {
        let s = &b[at..];
        let tag = &s[4..8];
        if at == 0 && tag != b"ftyp" {
            return None;
        }
        let mut n = u32::from_be_bytes(s[..4].try_into().ok()?) as usize;
        if n == 1 {
            if s.len() < 16 {
                break;
            }
            n = usize::try_from(u64::from_be_bytes(s[8..16].try_into().ok()?)).ok()?;
            if n < 16 {
                break;
            }
        } else if n == 0 && tag == b"mdat" {
            n = s.len()
        }
        if n < 8 || n > s.len() || !tag.iter().all(u8::is_ascii_graphic) {
            break;
        }
        meta |= tag == b"moov";
        media |= tag == b"mdat";
        at += n;
        if meta && media {
            return Some(at);
        }
    }
    None
}
pub fn motion_range(data: &[u8]) -> Option<std::ops::Range<usize>> {
    for (i, _) in data
        .windows(4)
        .enumerate()
        .filter(|(i, b)| *i > 4 && *b == b"ftyp")
        .take(64)
    {
        let off = i - 4;
        if let Some(len) = movie_end(&data[off..]) {
            return Some(off..off + len);
        }
    }
    None
}
pub fn movie(i: &Item) -> Res<Vec<u8>> {
    let mut d = i.data()?;
    if let Some(r) = motion_range(&d) {
        d.truncate(r.end);
        d.drain(..r.start);
        Ok(d)
    } else {
        if ext(&i.path) == "livp" {
            let mut z = zip::ZipArchive::new(fs::File::open(&i.path)?)?;
            for n in 0..z.len() {
                let f = z.by_index(n)?;
                if matches!(ext(Path::new(f.name())).as_str(), "mov" | "mp4")
                    && f.size() <= 384 << 20
                {
                    let mut buf = vec![];
                    f.take((384 << 20) + 1).read_to_end(&mut buf)?;
                    if buf.len() <= 384 << 20 {
                        return Ok(buf);
                    }
                }
            }
        } else if i.entry.is_none() {
            for e in ["mov", "mp4"] {
                let p = i.path.with_extension(e);
                if p != i.path && p.is_file() {
                    return Item::file(p).data();
                }
            }
        }
        Err("Встроенное видео не найдено".into())
    }
}
#[cfg(windows)]
pub fn video(bytes: Vec<u8>, tx: SyncSender<Arc<Pic>>) -> Res<()> {
    use std::{ffi::c_void, os::windows::ffi::OsStrExt};
    use windows_sys::Win32::Foundation::FreeLibrary;
    use windows_sys::Win32::System::LibraryLoader::*;
    type Ptr = *mut c_void;
    #[repr(C)]
    #[derive(Default)]
    struct Info {
        w: i32,
        h: i32,
        fps: f64,
        duration: f64,
    }
    type Reader = unsafe extern "C" fn(Ptr, *mut u8, i32) -> i32;
    type Seek = unsafe extern "C" fn(Ptr, i64, i32) -> i64;
    unsafe extern "C" fn input(p: Ptr, dst: *mut u8, n: i32) -> i32 {
        if n <= 0 || dst.is_null() {
            return -1;
        }
        let c = &mut *p.cast::<Cursor<Vec<u8>>>();
        c.read(std::slice::from_raw_parts_mut(dst, n as usize))
            .map_or(-1, |v| v as i32)
    }
    unsafe extern "C" fn seek(p: Ptr, off: i64, kind: i32) -> i64 {
        let c = &mut *p.cast::<Cursor<Vec<u8>>>();
        let len = c.get_ref().len() as i64;
        let base = match kind {
            0 => 0,
            1 => c.position() as i64,
            2 => len,
            65536 => return len,
            _ => return -1,
        };
        if let Some(v) = base.checked_add(off).filter(|v| (0..=len).contains(v)) {
            c.set_position(v as u64);
            v
        } else {
            -1
        }
    }
    struct Library(Ptr);
    impl Drop for Library {
        fn drop(&mut self) {
            unsafe {
                FreeLibrary(self.0);
            }
        }
    }
    type Close = unsafe extern "C" fn(Ptr);
    struct Session(Ptr, Close);
    impl Drop for Session {
        fn drop(&mut self) {
            unsafe { (self.1)(self.0) }
        }
    }
    let path = std::env::current_exe()?
        .with_file_name("Media")
        .join("wvmedia.dll");
    let path = path
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect::<Vec<_>>();
    unsafe {
        let dll = LoadLibraryExW(
            path.as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32 | LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
        );
        if dll.is_null() {
            return Err("Нет видеокодека".into());
        }
        let lib = Library(dll);
        macro_rules! fun {
            ($s:literal,$t:ty) => {
                std::mem::transmute::<_, $t>(
                    GetProcAddress(lib.0, concat!($s, "\0").as_ptr().cast())
                        .ok_or("Несовместимый видеокодек")?,
                )
            };
        }
        let open = fun!(
            "wv_motion_open",
            unsafe extern "C" fn(Ptr, Reader, Seek, *mut Info) -> Ptr
        );
        let next = fun!(
            "wv_motion_next",
            unsafe extern "C" fn(Ptr, *mut u8, i32, *mut f64, *mut i32, *mut i32) -> i32
        );
        let close = fun!("wv_motion_close", Close);
        let mut cur = Cursor::new(bytes);
        let mut info = Info::default();
        let raw = open(
            (&mut cur as *mut Cursor<Vec<u8>>).cast(),
            input,
            seek,
            &mut info,
        );
        if raw.is_null() {
            return Err("Не удалось открыть видео".into());
        }
        let sess = Session(raw, close);
        check(info.w as u32, info.h as u32)?;
        let cap = info.w * info.h * 4;
        let mut prev = None;
        let mut frame: Option<Pic> = None;
        loop {
            let mut v = vec![0; cap as usize];
            let (mut pts, mut w, mut h) = (0., 0, 0);
            let n = next(sess.0, v.as_mut_ptr(), cap, &mut pts, &mut w, &mut h);
            if n <= 0 {
                if let Some(last) = frame {
                    let _ = tx.send(Arc::new(last));
                }
                if n < 0 || prev.is_none() {
                    return Err("Ошибка видеопотока".into());
                }
                return Ok(());
            }
            check(w as u32, h as u32)?;
            if n != w * h * 4 || n > cap {
                return Err("Размер видеокадра".into());
            }
            v.truncate(n as usize);
            if let (Some(t), Some(mut last)) = (prev, frame.take()) {
                let delta: f64 = pts - t;
                if delta > 0. {
                    last.delay = (delta * 1000.).round().clamp(10., 60000.) as u32
                }
                if tx.send(Arc::new(last)).is_err() {
                    return Ok(());
                }
            }
            prev = Some(pts);
            frame = Some(Pic {
                source: None,
                buf: RgbaImage::from_raw(w as u32, h as u32, v).ok_or("Кадр")?,
                anim: true,
                delay: if info.fps > 0. {
                    (1000. / info.fps).clamp(10., 1000.) as u32
                } else {
                    33
                },
            });
        }
    }
}
#[test]
fn offsets() {
    let bytes = b"jpegMotionPhoto_Data\0\0\0\x0cftypisom\0\0\0\x08moov\0\0\0\x09mdat!trailer";
    let r = motion_range(bytes).unwrap();
    assert_eq!(&bytes[r], &bytes[20..bytes.len() - 7]);
    assert!(motion_range(&bytes[..40]).is_none());
    assert!(motion_range(b"ftyp").is_none())
}

// Check common Motion Photo metadata without rereading a multi-megabyte JPEG.
pub fn motion_candidate(item: &Item) -> bool {
    if item.entry.is_some() || !matches!(ext(&item.path).as_str(), "jpg" | "jpeg") {
        return true;
    }
    let Ok(file) = fs::File::open(&item.path) else {
        return false;
    };
    let mut data = Vec::new();
    if file.take(128 * 1024).read_to_end(&mut data).is_err() {
        return false;
    }
    [
        b"MotionPhoto".as_slice(),
        b"MicroVideo",
        b"MotionPhoto_Data",
        b"ftyp",
    ]
    .iter()
    .any(|tag| data.windows(tag.len()).any(|v| v == *tag))
}
