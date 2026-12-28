#[path = "explorer.rs"]
mod explorer;
#[path = "compare_view.rs"]
mod compare_view;
#[path = "gpu.rs"]
mod gpu;
#[path = "home.rs"]
mod home;
#[path = "lang.rs"]
mod lang;
#[path = "palette.rs"]
mod palette;
use crate::theme::{self, bgr, mix, readable};
use image::{imageops, RgbaImage};
use std::{
    cell::RefCell,
    collections::VecDeque,
    ffi::{OsStr, OsString},
    mem::{size_of, zeroed},
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::PathBuf,
    ptr::{null, null_mut},
    sync::{mpsc::*, Arc},
    thread,
    time::Instant,
};
use wannedview::*;
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::*, Gdi::*},
    System::{DataExchange::*, LibraryLoader::*, Memory::*},
    UI::{
        Controls::Dialogs::*, HiDpi::*, Input::KeyboardAndMouse::*, Shell::*,
        WindowsAndMessaging::*,
    },
};
const WAKE: u32 = WM_APP + 1;
const REDRAW: u32 = WM_APP + 2;
fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}
fn point(l: isize) -> (i32, i32) {
    (l as i16 as i32, (l >> 16) as i16 as i32)
}
fn wake(h: usize) {
    unsafe {
        PostMessageW(h as HWND, WAKE, 0, 0);
    }
}
thread_local! {static EVENTS:RefCell<VecDeque<(u32,usize,isize)>>=RefCell::new(VecDeque::new());}
unsafe extern "system" fn proc(h: HWND, m: u32, w: usize, l: isize) -> isize {
    match m {
        WM_DPICHANGED if l != 0 => {
            let r = *(l as *const RECT);
            SetWindowPos(
                h,
                null_mut(),
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            PostMessageW(h, REDRAW, 0, 0);
            return 0;
        }
        theme::CHANGED => {
            if theme::receive(w, l) {
                theme::title(windows::Win32::Foundation::HWND(h));
                PostMessageW(h, REDRAW, 0, 0);
            }
            return 0;
        }
        WM_DESTROY => {
            theme::unlisten(windows::Win32::Foundation::HWND(h));
            PostQuitMessage(0);
            return 0;
        }
        WM_ERASEBKGND => return 1,
        WM_PAINT => {
            let mut ps = zeroed();
            BeginPaint(h, &mut ps);
            EndPaint(h, &ps);
            PostMessageW(h, REDRAW, 0, 0);
            return 0;
        }
        WM_CHAR | WM_SIZE | WM_COMMAND | WM_DROPFILES | WM_KEYDOWN | WM_MOUSEWHEEL
        | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK | WM_MOUSEMOVE | WM_RBUTTONUP
        | WM_TIMER | WAKE | REDRAW | WM_CAPTURECHANGED => {}
        _ => return DefWindowProcW(h, m, w, l),
    }
    EVENTS.with(|q| q.borrow_mut().push_back((m, w, l)));
    0
}
unsafe fn dialog(h: HWND, save: bool) -> Option<PathBuf> {
    save_dialog(h, save, false)
}
unsafe fn save_dialog(h: HWND, save: bool, only_pdf: bool) -> Option<PathBuf> {
    let mut buf = vec![0u16; 32768];
    let mut of: OPENFILENAMEW = zeroed();
    let filters = if only_pdf {
        wide("PDF\0*.pdf\0\0")
    } else if save {
        wide("PNG\0*.png\0JPEG\0*.jpg\0WebP\0*.webp\0BMP\0*.bmp\0PDF\0*.pdf\0TIFF\0*.tiff\0GIF\0*.gif\0\0")
    } else {
        wide(format!(
            "Изображения, медиа и архивы\0{};*.zip;*.cbz;*.7z;*.cb7;*.rar;*.cbr;*.tar;*.cbt;*.livp;*.7zip;*.xz;*.bzip2;*.bz2;*.gz;*.gzip;*.wim;*.iso;*.cab\0Все файлы\0*.*\0\0",
            EXT.split_whitespace().chain(crate::media::TYPES.split_whitespace())
                .map(|e| format!("*.{e}"))
                .collect::<Vec<_>>()
                .join(";")
        ))
    };
    let def = wide(if only_pdf { "pdf" } else { "png" });
    of.lStructSize = size_of::<OPENFILENAMEW>() as u32;
    of.hwndOwner = h;
    of.lpstrFilter = filters.as_ptr();
    of.lpstrFile = buf.as_mut_ptr();
    of.nMaxFile = buf.len() as u32;
    of.nFilterIndex = 1;
    of.Flags = OFN_EXPLORER
        | OFN_NOCHANGEDIR
        | OFN_PATHMUSTEXIST
        | if save {
            OFN_OVERWRITEPROMPT
        } else {
            OFN_FILEMUSTEXIST
        };
    if save {
        of.lpstrDefExt = def.as_ptr()
    }
    let ok = if save {
        GetSaveFileNameW(&mut of)
    } else {
        GetOpenFileNameW(&mut of)
    };
    if ok == 0 {
        return None;
    }
    let n = buf.iter().position(|x| *x == 0)?;
    Some(OsString::from_wide(&buf[..n]).into())
}
fn popup(h: HWND, msg: &str) {
    unsafe {
        MessageBoxW(
            h,
            wide(msg).as_ptr(),
            wide("Wanned View").as_ptr(),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}
const HELP_EN: &str = "Ctrl+K   Find commands
Ctrl+V   Paste an image     Shift+right-click   Copy color
M   Play Motion Photo     Shift+M   Extract MP4
F7   Print preview     F8   Assign shortcut
G   Gallery     S   Slideshow     D   Favorites
Ctrl+F   Search     Ctrl+Z / Ctrl+Y   Undo / redo
Ctrl+T   New tab     Ctrl+Tab   Switch tabs
Ctrl+O   Open a file or archive
Ctrl+S   Save with backup     Ctrl+Shift+S   Save as
Ctrl+C   Copy image     Ctrl+Shift+C   Copy path
← / →   Browse files     Home / End   First / last
Mouse wheel   Zoom at cursor     Drag   Pan
0 / 1   Fit / 100%     R / Shift+R   Rotate     H / V   Flip
B   Pin the current image for comparison
Shift+B   Before / After     Shift+H   Rotate the divider
Shift+D   RGBA difference ×8     Esc   Exit comparison
Space   Pause animation     F5   Reload
F11 / double-click   Fullscreen     Esc   Exit fullscreen
F12   Interface colors

Video   Right-click for tracks, T for audio, J for subtitles
[ and ]   Adjust subtitle timing     K   Reset

Rotation and flip affect the current frame. The file on disk stays unchanged.";
const HELP:&str="Ctrl+K   Поиск всех команд\nCtrl+V   Вставить кадр     Shift+ПКМ   Копировать цвет\nM   Motion Photo     Shift+M   Извлечь MP4\nF7   Предпросмотр печати     F8   Назначить клавишу\nG   Галерея     S   Слайд-шоу     D   Избранное\nCtrl+F   Поиск     Ctrl+Z / Ctrl+Y   Отмена / повтор\nCtrl+T   Новая вкладка     Ctrl+Tab   Сменить вкладку\nCtrl+O   Открыть файл или архив\nCtrl+S   Сохранить с резервной копией\nCtrl+Shift+S   Сохранить как\nCtrl+C   Копировать изображение\nCtrl+Shift+C   Копировать путь\n← / →   Листать папку или архив\nHome / End   Первый или последний\nКолесо   Масштаб под курсором\nЛевая кнопка   Перетаскивание\n0 / 1   Вписать / 100%\nR / Shift+R   Повернуть\nH / V   Отразить\nB   Закрепить кадр слева для сравнения\nShift+B   До / После     Shift+H   Повернуть границу\nShift+D   Разница пикселей RGBA ×8     Esc   Выйти из сравнения\nПробел   Пауза анимации\nF5   Перечитать файл\nF11 / двойной щелчок   Полный экран\nF12   Цвета интерфейса\nEsc   Выйти из полноэкранного режима\n\nВидео   ПКМ — дорожки, T — звук, J — субтитры\n[ и ] — сдвиг субтитров, K — сброс\n\nПоворот и отражение применяются к текущему кадру. Оригинал остаётся на диске.";
#[path = "tools.rs"]
mod actions;
#[path = "colors.rs"]
pub(crate) mod colors;
#[path = "bar.rs"]
mod bar;
#[repr(C)]
struct FrameInfo {
    header: BITMAPINFOHEADER,
    masks: [u32; 3],
}
struct Surface {
    pic: Arc<Pic>,
    bgra: Vec<u8>,
}
impl Surface {
    fn new(pic: Arc<Pic>, light: bool) -> Self {
        if opaque(&pic.buf) {
            return Self {
                pic,
                bgra: Vec::new(),
            };
        }
        let mut v = pic.buf.as_raw().clone();
        let w = pic.buf.width() as usize;
        for (i, p) in v.chunks_exact_mut(4).enumerate() {
            let a = p[3] as u32;
            if a != 255 {
                let b = if light {
                    230
                } else if ((i % w) / 12 + (i / w) / 12) % 2 == 0 {
                    46
                } else {
                    34
                };
                for c in &mut p[..3] {
                    *c = ((*c as u32 * a + b * (255 - a) + 127) / 255) as u8
                }
            }
            p.swap(0, 2);
            p[3] = 255;
        }
        Self { pic, bgra: v }
    }
    fn pixels(&self) -> &[u8] {
        if self.bgra.is_empty() {
            self.pic.buf.as_raw()
        } else {
            &self.bgra
        }
    }
    unsafe fn frame_info(&self) -> FrameInfo {
        let mut header = self.info().bmiHeader;
        if self.bgra.is_empty() {
            header.biCompression = BI_BITFIELDS
        }
        FrameInfo {
            header,
            masks: [0xff, 0xff00, 0xff0000],
        }
    }
    fn native_dims(&self) -> (i32, i32) {
        self.pic
            .source
            .map(|(w, h)| (w as i32, h as i32))
            .unwrap_or_else(|| self.dims())
    }
    fn dims(&self) -> (i32, i32) {
        let (w, h) = self.pic.buf.dimensions();
        (w as i32, h as i32)
    }
    unsafe fn info(&self) -> BITMAPINFO {
        let (w, h) = self.dims();
        let mut info: BITMAPINFO = zeroed();
        let b = &mut info.bmiHeader;
        b.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        b.biWidth = w;
        b.biHeight = -h;
        b.biPlanes = 1;
        b.biBitCount = 32;
        info
    }
}
unsafe fn clip(h: HWND, data: &[u8], fmt: u32) {
    let mem = GlobalAlloc(GMEM_MOVEABLE, data.len());
    if mem.is_null() {
        return;
    }
    let dst = GlobalLock(mem);
    if dst.is_null() {
        GlobalFree(mem);
        return;
    }
    std::ptr::copy_nonoverlapping(data.as_ptr(), dst.cast(), data.len());
    GlobalUnlock(mem);
    if OpenClipboard(h) == 0 {
        GlobalFree(mem);
        return;
    }
    EmptyClipboard();
    let cut = fmt == u32::MAX;
    if SetClipboardData(if cut { 15 } else { fmt }, mem).is_null() {
        GlobalFree(mem);
    }
    if cut {
        let f = RegisterClipboardFormatW(wide("Preferred DropEffect").as_ptr());
        if f != 0 {
            let m = GlobalAlloc(GMEM_MOVEABLE, 4);
            if !m.is_null() {
                let p = GlobalLock(m);
                if !p.is_null() {
                    p.cast::<u32>().write(2);
                    GlobalUnlock(m);
                    if SetClipboardData(f, m).is_null() {
                        GlobalFree(m);
                    }
                } else {
                    GlobalFree(m);
                }
            }
        }
    }
    CloseClipboard();
}
fn export(path: PathBuf, buf: &RgbaImage) -> Res<()> {
    let data = encode(&path, buf)?;
    std::fs::write(path, data)?;
    Ok(())
}
fn encode(path: &std::path::Path, buf: &RgbaImage) -> Res<Vec<u8>> {
    let fmt = match ext(&path).as_str() {
        "pdf" => {
            return pdf(buf);
        }
        "tiff" | "tif" => image::ImageFormat::Tiff,
        "gif" => image::ImageFormat::Gif,
        "png" => image::ImageFormat::Png,
        "jpeg" | "jpg" => image::ImageFormat::Jpeg,
        "webp" => image::ImageFormat::WebP,
        "bmp" => image::ImageFormat::Bmp,
        _ => return Err("Укажите расширение PNG, JPG, WebP, TIFF, PDF, GIF или BMP".into()),
    };
    let mut file = std::io::Cursor::new(Vec::new());
    if fmt == image::ImageFormat::Jpeg {
        image::DynamicImage::ImageRgba8(buf.clone())
            .to_rgb8()
            .write_to(&mut file, fmt)?
    } else {
        buf.write_to(&mut file, fmt)?
    }
    Ok(file.into_inner())
}
type Stamp = Option<(std::time::SystemTime, u64)>;
enum Reply {
    Compared(std::sync::Weak<()>, Option<compare_view::Report>),
    Adjacent(u64, Item, Arc<Pic>),
    Status(u64, String),
    Written(Item, Result<String, String>),
    Notice(String),
    VideoError(u64, String),
    Thumb(u64, usize, Arc<Pic>),
    Done(String),
    List(u64, Result<Vec<Item>, String>),
    Loaded(u64, Item, Stamp, Result<Arc<Pic>, String>),
    Saved(Result<(), String>),
    Edited(u64, Arc<Pic>, Result<Arc<Pic>, String>),
}

type Job = (u64, Item, (u32, u32), bool, PathBuf, u64);
struct Loader {
    epoch: Arc<std::sync::atomic::AtomicU64>,
    send: [Sender<Job>; 2],
}
impl Loader {
    fn new(tx: Sender<Reply>, h: usize) -> Self {
        let epoch = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let send = std::array::from_fn(|n| {
            let (send, rx) = channel::<Job>();
            let version = epoch.clone();
            let tx = tx.clone();
            thread::spawn(move || {
                if n == 1 {
                    unsafe {
                        use windows_sys::Win32::System::Threading::*;
                        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                    }
                }
                while let Ok((id, item, size, spec, root, disk)) = rx.recv() {
                    let stale = || version.load(std::sync::atomic::Ordering::Acquire) != id;
                    if stale() {
                        continue;
                    }
                    let stamp = item.stamp();
                    let result = std::panic::catch_unwind(|| {
                        if spec && !small_neighbor(&item.path) {
                            return Err("skip".into());
                        }
                        quick_view(&item, size, &root, disk, stale)
                    })
                    .map_err(|_| "Ошибка декодера".to_string())
                    .and_then(|v| v.map(Arc::new).map_err(|e| e.to_string()));
                    if !stale() {
                        if tx.send(Reply::Loaded(id, item, stamp, result)).is_err() {
                            break;
                        }
                        wake(h)
                    }
                }
            });
            send
        });
        Self { epoch, send }
    }
    fn cancel(&self) -> u64 {
        self.epoch.fetch_add(1, std::sync::atomic::Ordering::AcqRel) + 1
    }
}
#[derive(Default)]
struct Back {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    size: (i32, i32),
}
impl Drop for Back {
    fn drop(&mut self) {
        unsafe {
            if !self.dc.is_null() {
                SelectObject(self.dc, self.old);
                DeleteObject(self.bmp);
                DeleteDC(self.dc);
            }
        }
    }
}
impl Back {
    unsafe fn get(&mut self, dc: HDC, w: i32, h: i32) -> HDC {
        if self.size != (w, h) {
            let d = CreateCompatibleDC(dc);
            if d.is_null() {
                return dc;
            }
            let bmp = CreateCompatibleBitmap(dc, w, h);
            if bmp.is_null() {
                DeleteDC(d);
                return dc;
            }
            let old = SelectObject(d, bmp);
            *self = Self {
                dc: d,
                bmp,
                old,
                size: (w, h),
            };
        }
        self.dc
    }
}
struct App {
    palette: palette::Palette,
    tools: actions::Tools,
    h: HWND,
    tx: Sender<Reply>,
    rx: Receiver<Reply>,
    list: Vec<Item>,
    index: usize,
    serial: u64,
    gpu: RefCell<gpu::Renderer>,
    loader: Loader,
    back: RefCell<Back>,
    pending: Option<(Item, (u32, u32))>,
    upgrade: bool,
    waiting: Option<usize>,
    edit_id: u64,
    editing: bool,
    previous: Option<Surface>,
    ahead: usize,
    gallery_work: Arc<std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>>,
    gallery_wake: SyncSender<()>,
    preview_stamp: Stamp,
    want: Option<Item>,
    cache: Cache,
    shown: Option<Surface>,
    pin: Option<Surface>,
    comparison: Option<compare_view::Preview>,
    zoom: f64,
    pan: (i32, i32),
    drag: Option<(i32, i32)>,
    paused: bool,
    light: bool,
    anim: Option<Receiver<Arc<Pic>>>,
    due: Instant,
    msg: String,
    full: Option<(RECT, isize, HMENU, bool)>,
    dir: isize,
    redraw: bool,
}
impl App {
    fn new(h: HWND) -> Self {
        Self::with_tools(h, actions::prefs())
    }
    fn with_tools(h: HWND, tools: actions::Tools) -> Self {
        let (tx, rx) = channel();
        let gallery_work: Arc<std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>> =
            Default::default();
        let (gallery_wake, wake_rx) = sync_channel(1);
        let jobs = gallery_work.clone();
        thread::spawn(move || {
            unsafe {
                use windows_sys::Win32::System::Threading::*;
                SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
            }
            while wake_rx.recv().is_ok() {
                let work = jobs.lock().unwrap_or_else(|e| e.into_inner()).take();
                if let Some(f) = work {
                    f()
                }
            }
        });
        Self {
            gallery_work,
            gallery_wake,
            waiting: None,
            edit_id: 0,
            editing: false,
            previous: None,
            ahead: 0,
            palette: Default::default(),
            tools,
            h,
            gpu: Default::default(),
            loader: Loader::new(tx.clone(), h as usize),
            tx,
            rx,
            list: vec![],
            index: 0,
            serial: 0,
            back: Default::default(),
            pending: None,
            upgrade: false,
            preview_stamp: None,
            want: None,
            cache: Cache::default(),
            shown: None,
            pin: None,
            comparison: None,
            zoom: 0.,
            pan: (0, 0),
            drag: None,
            paused: false,
            light: false,
            anim: None,
            due: Instant::now(),
            msg: String::new(),
            full: None,
            dir: 1,
            redraw: true,
        }
    }
    fn item(&self) -> Option<&Item> {
        self.list.get(self.index)
    }
    fn open(&mut self, path: PathBuf) {
        if crate::media::play(&path) {
            return;
        }
        let path = std::path::absolute(&path).unwrap_or(path);
        self.hide_grid();
        self.tools.before_movie = None;
        self.tools.panel = 0;
        self.loader.cancel();
        self.pending = None;
        self.upgrade = false;
        self.previous = None;
        self.waiting = None;
        self.edit_id += 1;
        self.editing = false;
        self.serial += 1;
        unsafe {
            KillTimer(self.h, 1);
        }
        let id = self.serial;
        self.anim = None;
        self.shown = None;
        self.list.clear();
        self.index = 0;
        self.want = None;
        self.msg = "Читаю папку…".into();
        self.redraw = true;
        if !archive(&path) && !path.is_dir() {
            self.list.push(Item::file(path.clone()));
            self.select(0)
        }
        let tx = self.tx.clone();
        let h = self.h as usize;
        let follow = self.tools.opt.explorer;
        thread::spawn(move || {
            let result = list(&path)
                .map(|mut v| {
                    if follow {
                        explorer::sort(&mut v);
                    }
                    v
                })
                .map_err(|e| e.to_string());
            let _ = tx.send(Reply::List(id, result));
            wake(h)
        });
    }

    fn target(&self) -> (u32, u32) {
        let (_, w, h) = self.area();
        if self.zoom > 0.
            || self.tools.opt.nearest
            || self.tools.opt.autosize
            || self.tools.opt.side
        {
            (0, 0)
        } else {
            (w.max(640) as u32, h.max(480) as u32)
        }
    }
    fn load(&mut self, item: Item) {
        let id = self.loader.cancel();
        let spec = self.want.is_none();
        let root = if self.tools.history {
            actions::thumb_root()
        } else {
            PathBuf::new()
        };
        self.pending = spec.then(|| (item.clone(), self.target()));
        let _ = self.loader.send[spec as usize].send((
            id,
            item,
            self.target(),
            spec,
            root,
            disk_epoch(),
        ));
    }
    fn upgrade_async(&mut self) {
        if self.upgrade || !self.shown.as_ref().is_some_and(|s| s.pic.source.is_some()) {
            return;
        }
        if let Some(k) = self.item().cloned() {
            self.pending = None;
            let id = self.loader.cancel();
            self.upgrade = self.loader.send[0]
                .send((id, k, (0, 0), false, PathBuf::new(), disk_epoch()))
                .is_ok();
        }
    }
    fn select(&mut self, index: usize) {
        if index >= self.list.len() {
            return;
        }
        unsafe { self.end_comparison() }
        if self.tools.strip {
            if self.tools.start != index / 12 * 12 || self.tools.thumbs.is_empty() {
                self.page(index)
            }
            self.tools.gallery = false;
        } else {
            self.hide_grid()
        }
        self.waiting = None;
        self.edit_id += 1;
        self.editing = false;
        self.ahead = 0;
        self.tools.opt.base = None;
        self.tools.opt.rotation = 0;
        self.tools.opt.mode = 0;
        self.tools.before_movie = None;
        self.tools.undo.clear();
        self.tools.redo.clear();
        self.index = index;
        if self.tools.progress {
            unsafe { self.task_progress() }
        }
        let item = self.list[index].clone();
        self.upgrade = false;
        self.want = Some(item.clone());
        self.anim = None;
        self.paused = false;
        if !self.tools.opt.keep_zoom {
            self.zoom = 0.;
            self.pan = (0, 0);
        }
        self.redraw = true;
        unsafe {
            KillTimer(self.h, 1);
            SetWindowTextW(
                self.h,
                wide(format!(
                    "{}   —   Wanned View",
                    if self.tools.fullpath {
                        item.path.display().to_string()
                    } else {
                        item.name()
                    }
                ))
                .as_ptr(),
            );
        }
        let target = self.target();
        if let Some(pic) = self.cache.get(&item).filter(|p| {
            p.source.is_none()
                || (target.0 > 0 && (p.buf.width() >= target.0 || p.buf.height() >= target.1))
        }) {
            self.loader.cancel();
            self.pending = None;
            self.preview_stamp = item.stamp();
            self.show(item, pic)
        } else {
            if let Some(old) = self.shown.take() {
                if old.pic.buf.len() <= 32 << 20 {
                    self.previous = Some(old)
                } else {
                    self.previous = None
                }
            }
            self.msg = "Открываю…".into();
            if self.pending.take() != Some((item.clone(), target)) {
                self.load(item)
            }
        }
    }
    fn show(&mut self, item: Item, pic: Arc<Pic>) {
        self.remember(&item);
        self.previous = None;
        unsafe {
            SetTimer(self.h, 65, 45000, None);
        }
        let motion_item = item.clone();
        self.want = None;
        self.msg.clear();
        self.redraw = true;
        if animated_avif(&item) {
            self.shown = Some(Surface::new(pic, self.light));
            unsafe { self.movie_start(item, true) }
            return;
        }
        if pic.anim {
            let (tx, rx) = sync_channel(1);
            self.anim = Some(rx);
            self.due = Instant::now() + std::time::Duration::from_millis(pic.delay as u64);
            thread::spawn(move || {
                let _ = play(item, tx);
            });
            unsafe {
                SetTimer(self.h, 1, 15, None);
            }
        }
        self.shown = Some(Surface::new(pic, self.light));
        if self.tools.opt.side {
            self.adjacent()
        } else {
            self.preload()
        }
        unsafe {
            if self.tools.opt.autosize && self.full.is_none() {
                self.more(136)
            } else if self.tools.opt.keep_center && self.full.is_none() {
                self.more(123)
            }
            if self.tools.opt.auto_movie
                && matches!(
                    ext(&motion_item.path).as_str(),
                    "jpg" | "jpeg" | "heic" | "heif" | "livp"
                )
            {
                self.launch_movie(motion_item, false, true)
            }
        }
    }
    fn preload(&mut self) {
        if self.tools.strip
            || self.tools.gallery
            || self.want.is_some()
            || self.list.len() < 2
            || self
                .shown
                .as_ref()
                .is_none_or(|v| v.pic.anim || v.pic.buf.len() > 32 << 20)
        {
            return;
        }
        if unsafe { IsIconic(self.h) } != 0 || self.upgrade || self.pending.is_some() {
            return;
        }
        let bytes = self.shown.as_ref().map_or(0, |s| s.pic.buf.len());
        let limit = if bytes <= 6 << 20 {
            4
        } else if bytes <= 10 << 20 {
            2
        } else {
            1
        };
        while self.ahead < limit.min(self.list.len() - 1) {
            self.ahead += 1;
            let pos = self.index as isize + self.dir * self.ahead as isize;
            if self.tools.no_loop && !(0..self.list.len() as isize).contains(&pos) {
                return;
            }
            let item = self.list[pos.rem_euclid(self.list.len() as isize) as usize].clone();
            if item.entry.is_none()
                && matches!(
                    ext(&item.path).as_str(),
                    "png" | "jpg" | "jpeg" | "bmp" | "webp"
                )
                && self.cache.get(&item).is_none()
            {
                self.load(item);
                break;
            }
        }
    }
    fn receive(&mut self) {
        while let Ok(reply) = self.rx.try_recv() {
            match reply {
                Reply::Compared(ticket, report) => self.comparison_ready(ticket, report),
                Reply::Adjacent(n, k, p) if n == self.tools.opt.side_gen && self.tools.opt.side => {
                    self.cache.put(k.clone(), k.stamp(), p.clone());
                    self.pin = Some(Surface::new(p, self.light));
                    self.redraw = true
                }
                Reply::Status(n, s) if n == self.serial => {
                    self.msg = s;
                    self.redraw = true
                }
                Reply::Written(k, r) => {
                    self.tools.opt.writing = false;
                    self.msg.clear();
                    self.redraw = true;
                    match r {
                        Ok(s) => {
                            self.cache.clear();
                            if self.item() == Some(&k) {
                                self.select(self.index)
                            }
                            popup(self.h, &s)
                        }
                        Err(e) => popup(self.h, &e),
                    }
                }
                Reply::Thumb(v, i, p)
                    if self
                        .tools
                        .generation
                        .load(std::sync::atomic::Ordering::Relaxed)
                        == v =>
                {
                    if let Some(slot) = self.tools.thumbs.get_mut(i) {
                        *slot = Some(Surface::new(p, self.light));
                        self.redraw = true
                    }
                }
                Reply::VideoError(n, msg)
                    if n == self
                        .tools
                        .generation
                        .load(std::sync::atomic::Ordering::Relaxed) =>
                {
                    self.msg = msg;
                    self.redraw = true
                }
                Reply::Notice(s) => popup(self.h, &s),
                Reply::Done(msg) => {
                    self.tools.batch = false;
                    self.msg.clear();
                    popup(self.h, &msg);
                    self.redraw = true
                }
                Reply::List(n, r) if n == self.serial => match r {
                    Ok(items) if !items.is_empty() => {
                        let idx = self.item().and_then(|v| items.iter().position(|x| x == v));
                        if self.list.is_empty() || idx.is_some() {
                            if self.msg == "Ищу изображения…" {
                                self.msg.clear();
                            }
                            self.list = items;
                            if let Some(i) = idx {
                                self.index = i;
                                if self.tools.strip {
                                    self.page(i);
                                    self.tools.gallery = false;
                                }
                                if self.tools.opt.side {
                                    self.adjacent()
                                } else {
                                    self.preload()
                                }
                            } else {
                                self.select(0)
                            }
                        }
                        self.redraw = true
                    }
                    _ if self.list.is_empty() => {
                        self.msg =
                            "Не удалось открыть папку или архив. Нет доступных изображений.".into();
                        self.redraw = true
                    }
                    _ => {}
                },
                Reply::Loaded(id, k, stamp, r) => {
                    if self.loader.epoch.load(std::sync::atomic::Ordering::Acquire) != id {
                        continue;
                    }
                    self.pending = None;
                    if self.upgrade {
                        let waiting = self.waiting.take();
                        self.upgrade = false;
                        if self.item() == Some(&k)
                            && self.preview_stamp == stamp
                            && k.stamp() == stamp
                        {
                            if let Ok(p) = r {
                                self.shown = Some(Surface::new(p, self.light));
                                self.msg.clear();
                                self.redraw = true;
                                if let Some(cmd) = waiting {
                                    unsafe { self.command(cmd) }
                                }
                                continue;
                            }
                        }
                        self.zoom = 0.;
                        self.pan = (0, 0);
                        self.msg = "Оригинал недоступен".into();
                        self.redraw = true;
                        continue;
                    }
                    if matches!(r.as_ref(),Err(e) if e=="skip") {
                        if self.want.as_ref() == Some(&k) {
                            self.load(k)
                        } else {
                            self.preload()
                        }
                        continue;
                    }
                    if k.stamp() != stamp {
                        if self.want.as_ref() == Some(&k) {
                            self.want = None;
                            self.msg = "Файл изменён при загрузке".into();
                            self.redraw = true
                        }
                        continue;
                    }

                    if let Ok(ref pic) = r {
                        self.cache.put(k.clone(), stamp, pic.clone());
                    }
                    if self.want.as_ref() == Some(&k) {
                        match r {
                            Ok(pic) => {
                                self.preview_stamp = stamp;
                                self.show(k, pic)
                            }
                            Err(e) => {
                                self.previous = None;
                                self.want = None;
                                self.msg = e;
                                self.redraw = true
                            }
                        }
                    } else if let Some(item) = self.want.clone() {
                        self.load(item)
                    } else {
                        self.preload()
                    }
                }
                Reply::Edited(id, base, result) if self.edit_id == id => {
                    self.editing = false;
                    self.msg.clear();
                    self.redraw = true;
                    if self
                        .shown
                        .as_ref()
                        .is_some_and(|s| Arc::ptr_eq(&s.pic, &base))
                    {
                        match result {
                            Ok(pic) => {
                                self.history_push();
                                unsafe { self.replace_view(pic) }
                            }
                            Err(e) => popup(self.h, &e),
                        }
                    }
                }
                Reply::Saved(r) => {
                    match r {
                        Ok(()) => self.msg = "Копия сохранена".into(),
                        Err(e) => popup(self.h, &e),
                    }
                    self.redraw = true
                }
                _ => {}
            }
        }
    }
    fn step(&mut self, d: isize) {
        if self.list.len() < 2 {
            return;
        }
        if self.tools.no_loop && !(0..self.list.len() as isize).contains(&(self.index as isize + d))
        {
            return;
        }
        self.dir = d.signum();
        self.select((self.index as isize + d).rem_euclid(self.list.len() as isize) as usize)
    }
    fn size(&self) -> (i32, i32) {
        unsafe {
            let mut r = zeroed();
            GetClientRect(self.h, &mut r);
            (r.right, r.bottom)
        }
    }
    fn unit(&self, n: i32) -> i32 {
        unsafe { n * GetDpiForWindow(self.h) as i32 / 96 }
    }
    fn area(&self) -> (i32, i32, i32) {
        let (w, h) = self.size();
        let x = if self.pin.is_some() && !self.tools.blink && self.comparison.is_none() {
            w / 2
        } else {
            0
        };
        (
            x,
            w - x,
            (h - if !self.bar_visible() {
                0
            } else {
                self.unit(if self.tools.strip { 178 } else { 88 })
            })
            .max(1),
        )
    }
    fn scale(&self) -> f64 {
        if self.zoom > 0. {
            return self.zoom;
        }
        let Some(s) = &self.shown else { return 1. };
        let (_, w, h) = self.area();
        let (u, v) = s.native_dims();
        (w.max(1) as f64 / u as f64)
            .min(h.max(1) as f64 / v as f64)
            .min(1.)
    }
    fn magnify(&mut self, z: f64, mouse: Option<(i32, i32)>) {
        self.upgrade_async();
        let old = self.scale().max(0.00001);
        let target = z.clamp(0.001, 64.);
        let (x, w, h) = self.area();
        let (cx, cy) = (x + w / 2, h / 2);
        let (mx, my) = mouse.unwrap_or((cx, cy));
        let k = target / old;
        self.pan = (
            ((mx - cx) as f64 * (1. - k) + self.pan.0 as f64 * k)
                .round()
                .clamp(-5000000., 5000000.) as i32,
            ((my - cy) as f64 * (1. - k) + self.pan.1 as f64 * k)
                .round()
                .clamp(-5000000., 5000000.) as i32,
        );
        self.zoom = target;
        if self.tools.opt.scroll_zoom && self.full.is_none() {
            if let Some(s) = self.shown.as_ref() {
                let (w, h) = s.dims();
                unsafe {
                    let x = ((w as f64 * target) as i32 + self.unit(16))
                        .clamp(self.unit(320), GetSystemMetrics(0).max(self.unit(320)));
                    let y = ((h as f64 * target) as i32 + self.unit(128))
                        .clamp(self.unit(240), GetSystemMetrics(1).max(self.unit(240)));
                    SetWindowPos(self.h, null_mut(), 0, 0, x, y, SWP_NOMOVE | SWP_NOZORDER);
                }
            }
        }

        self.redraw = true;
    }
    unsafe fn command(&mut self, id: usize) {
        let h = self.h;
        self.redraw = true;
        if id == 113 && self.full.is_some() {
            self.command(16)
        }
        if id == 113 {
            self.tools.hidden = false
        }
        if id == 113 {
            self.tools.opt.bottom_off = false
        }
        if self.tools.capture.is_some() && !matches!(id,238|100..=107|113..=115|130..=134|230..=237)
        {
            self.bind(id);
            return;
        }
        if !matches!(id,100..=107|130..=134|230..=237) {
            self.tools.panel = 0;
        }
        if id == 249 {
            if let Err(error) = theme::edit() {
                popup(h, &format!("Не удалось открыть настройки цвета. {error}"));
            }
            return;
        }
        if !matches!(id,238|1|4..=7|10..=15|17|19|20|25|30|31|40|44|45|46|100..=107|130..=134|230..=237)
            && self.shown.as_ref().is_some_and(|s| s.pic.source.is_some())
        {
            self.waiting = Some(id);
            self.upgrade_async();
            self.msg = "Загружаю оригинал…".into();
            return;
        }
        if self.editing && matches!(id,2|3|21..=24|55..=73|160..=181|192) {
            return;
        }
        if self.tools.gallery
            && !matches!(id,100..=107|130..=134|230..=237)
            && !matches!(id, 40 | 238)
        {
            self.hide_grid()
        }
        if matches!(id, 18 | 186) {
            self.tools.opt.side = false;
            self.tools.opt.side_gen += 1;
            self.tools.opt.base = None;
        }
        if matches!(id, 18 | 71..=73 | 109 | 116..=118 | 186 | 198..=200) {
            self.end_comparison();
        }
        if matches!(id, 250 | 251) {
            self.start_comparison(id);
            return;
        }
        if matches!(id,21..=24|55..=70|87|152|160..=181|229) {
            self.tools.opt.base = None;
            self.tools.opt.mode = 0
        }
        match id{
1=>if let Some(p)=dialog(h,false){self.open(p)},
2=>if let Some(s)=&self.shown{if let Some(p)=dialog(h,true){
if p.exists() && self.item().is_some_and(|i|std::fs::canonicalize(&p).ok()==std::fs::canonicalize(&i.path).ok()){popup(h,"Выберите другое имя для копии.");return}
let pic=s.pic.clone();let tx=self.tx.clone();let handle=h as usize;thread::spawn(move||{let _=tx.send(Reply::Saved(export(p,&pic.buf).map_err(|e|e.to_string())));wake(handle);});}},
3=>if let Some(s)=&self.shown{let b=s.info().bmiHeader;let mut data=std::slice::from_raw_parts((&b as *const BITMAPINFOHEADER).cast::<u8>(),40).to_vec();data.extend_from_slice(s.pixels());if s.bgra.is_empty(){for p in data[40..].chunks_exact_mut(4){p.swap(0,2)}}clip(h,&data,8)},
4=>if let Some(i)=self.item(){let a=wide(&i.path);clip(h,std::slice::from_raw_parts(a.as_ptr().cast(),a.len()*2),13)},
5=>if let Some(i)=self.item(){let _=std::process::Command::new("explorer.exe").arg("/select,").arg(&i.path).spawn();},
6=>if let Some(i)=self.item().cloned(){self.cache.clear();self.open(i.path)},
7=>{DestroyWindow(h);},
10=>self.step(-1),11=>self.step(1),12|13=>{if id==13{self.upgrade_async()}else if self.upgrade{self.loader.cancel();self.upgrade=false;self.waiting=None;self.msg.clear()}self.zoom=if id==12{0.}else{1.};self.pan=(0,0)},
14|15=>self.magnify(self.scale()*if id==14{1.25}else{0.8},None),
16=>{let mut r=zeroed();
if let Some((rect,style,m,max))=self.full.take(){SetWindowLongPtrW(h,GWL_STYLE,style);SetMenu(h,m);r=rect;if max{ShowWindow(h,SW_MAXIMIZE);return}}
else{let mut info:MONITORINFO=zeroed();info.cbSize=size_of::<MONITORINFO>()as u32;
if GetMonitorInfoW(MonitorFromWindow(h,MONITOR_DEFAULTTONEAREST),&mut info)==0{return}
let max=IsZoomed(h)!=0;if max{ShowWindow(h,SW_RESTORE);}GetWindowRect(h,&mut r);
let style=GetWindowLongPtrW(h,GWL_STYLE);self.full=Some((r,style,GetMenu(h),max));SetMenu(h,null_mut());SetWindowLongPtrW(h,GWL_STYLE,style & !(WS_OVERLAPPEDWINDOW as isize));r=info.rcMonitor;}
SetWindowPos(h,null_mut(),r.left,r.top,r.right-r.left,r.bottom-r.top,SWP_FRAMECHANGED|SWP_NOZORDER);},
17 if self.anim.is_some()=>{self.paused=!self.paused;if self.paused{KillTimer(h,1);}else{SetTimer(h,1,15,None);}},
18=>{if self.tools.blink{self.tool(117)}if self.pin.take().is_none(){self.pin=self.shown.as_ref().map(|s|Surface::new(s.pic.clone(),self.light))}self.command(12)},
19=>{self.light=!self.light;for s in [&mut self.pin,&mut self.shown].into_iter().flatten(){*s=Surface::new(s.pic.clone(),self.light)}},
20=>{self.cache.clear();actions::clear_thumbs()},
21..=24|40..=248=>{self.tool(id);if self.tools.strip&&matches!(id,44|45|48..=54|78..=80|96|156|182..=185){self.page(self.index);self.tools.gallery=false}},
25=>if let(Some(i),Some(s))=(self.item(),&self.shown){let(w,y)=s.native_dims();popup(h,&format!("{}\n{} × {} px\n{}\n{}",i.name(),w,y,i.path.display(),metadata(i)))},
30=>popup(h,if self.tools.lang=="en" { HELP_EN } else { HELP }),31=>popup(h,concat!("Wanned View   /   ", env!("CARGO_PKG_VERSION"), "\n\nФото, видео и музыка\nWindows x64   ·   Rust\n\nWanned   ·   GPL v3")),_=>{}
}
        if matches!(id,46|89|97|116|143..=147|188|189|191|195..=197|211..=226) {
            self.tools.persist()
        }
    }
    unsafe fn event(&mut self, m: u32, w: usize, l: isize) {
        if self.palette_event(m, w, l) {
            return;
        }
        let (x, y) = point(l);
        let h = self.h;
        match m {
            WM_SIZE if w == SIZE_MINIMIZED as usize => {
                self.cache.clear();
                self.previous = None;
                *self.back.get_mut() = Back::default();
                *self.gpu.get_mut() = Default::default();
                actions::trim_ram();
                if self.pending.take().is_some() {
                    self.loader.cancel();
                }
                self.redraw = false;
            }
            WM_SIZE | REDRAW => {
                self.redraw = true;
                if m == WM_SIZE
                    && self.shown.as_ref().is_some_and(|s| {
                        s.pic.source.is_some()
                            && self.scale() * s.native_dims().0 as f64 > s.dims().0 as f64 + 1.
                    })
                {
                    self.upgrade_async()
                }
            }
            WAKE => self.receive(),
            WM_COMMAND => self.command(w & 65535),
            WM_DROPFILES => {
                let drop = w as HDROP;
                let mut path = vec![0; DragQueryFileW(drop, 0, null_mut(), 0) as usize + 1];
                let n = DragQueryFileW(drop, 0, path.as_mut_ptr(), path.len() as u32);
                DragFinish(drop);
                if n > 0 {
                    self.open(OsString::from_wide(&path[..n as usize]).into())
                }
            }
            WM_MOUSEWHEEL => {
                if self.tools.gallery {
                    let start = if (w >> 16) as i16 > 0 {
                        self.tools.start.saturating_sub(12)
                    } else if self.tools.start + 12 < self.list.len() {
                        self.tools.start + 12
                    } else {
                        return;
                    };
                    self.page(start);
                    return;
                }
                if self.tools.scroll && GetKeyState(17) >= 0 {
                    self.pan.1 += (w >> 16) as i16 as i32;
                    self.redraw = true;
                    return;
                }
                let mut p = POINT { x, y };
                ScreenToClient(h, &mut p);
                self.magnify(
                    self.scale()
                        * (1. + self.tools.opt.speed as f64 / 100.)
                            .powf((w >> 16) as i16 as f64 / 120.),
                    Some((p.x, p.y)),
                )
            }
            WM_LBUTTONDBLCLK if self.divider_hit(x, y) => self.center_divider(),
            WM_LBUTTONDBLCLK if !self.is_home() && y < self.area().2 => self.command(16),
            WM_RBUTTONUP | WM_LBUTTONDOWN
                if self.tools.picker || (m == WM_RBUTTONUP && GetKeyState(16) < 0) =>
            {
                self.tools.picker = false;
                let dc = GetDC(h);
                let p = GetPixel(dc, x, y);
                ReleaseDC(h, dc);
                let text = format!(
                    "#{:02X}{:02X}{:02X}",
                    p & 255,
                    (p >> 8) & 255,
                    (p >> 16) & 255
                );
                let a = wide(&text);
                clip(
                    h,
                    std::slice::from_raw_parts(a.as_ptr().cast(), a.len() * 2),
                    13,
                );
                self.msg = text;
                self.redraw = true
            }
            WM_LBUTTONDOWN => {
                let id = self.hit(x, y);
                if id > 0 {
                    self.command(id);
                    return;
                }
                if self.tools.panel != 0 {
                    self.tools.panel = 0;
                    self.redraw = true;
                    return;
                }
                if self.is_home() {
                    return;
                }
                if self.tools.strip
                    && !self.tools.gallery
                    && self.full.is_none()
                    && !self.tools.hidden
                    && y >= self.area().2
                    && y < self.area().2 + self.unit(90)
                {
                    let idx = self.tools.start + (x / (self.size().0 / 12).max(1)) as usize;
                    self.select(idx);
                    return;
                }
                if y >= self.area().2 {
                    return;
                }
                if self.tools.gallery {
                    let i = self.tools.start
                        + (y / (self.area().2 / 3).max(1) * 4 + x / (self.size().0 / 4).max(1))
                            as usize;
                    if i < self.tools.start + 12 {
                        self.select(i)
                    }
                } else if self.divider_hit(x, y) {
                    self.grab_divider(x, y);
                } else if self.nav_at(x, y) != 0 {
                    self.command(self.nav_at(x, y))
                } else if self.shown.is_none() {
                    self.command(1)
                } else {
                    self.drag = Some((x, y));
                    SetCapture(h);
                }
            }
            WM_LBUTTONUP => {
                self.drag_divider(x, y);
                self.release_divider();
                self.drag = None;
                ReleaseCapture();
            }
            WM_CAPTURECHANGED => {
                self.release_divider();
                self.drag = None;
            }
            WM_MOUSEMOVE => {
                if self.drag_divider(x, y) {
                    return;
                }
                if self.drag.is_none() && self.divider_hit(x, y) {
                    self.divider_cursor();
                }
                let vis = self.bar_visible();
                let (px, py) = self.tools.opt.mouse;
                self.tools.opt.mouse = (x, y);
                if vis != self.bar_visible() || self.nav_at(px, py) != self.nav_at(x, y) {
                    self.redraw = true
                }
                let id = self.hit(x, y);
                if id != self.tools.hover {
                    self.tools.hover = id;
                    self.redraw = true;
                }
                if let Some((a, b)) = self.drag {
                    self.pan.0 += x - a;
                    self.pan.1 += y - b;
                    self.drag = Some((x, y));
                    self.redraw = true
                }
            }
            WM_RBUTTONUP => self.command(12),
            WM_TIMER if w == 65 => {
                KillTimer(h, 65);
                if self.want.is_none() && !self.upgrade {
                    self.cache.clear();
                    actions::trim_ram();
                    if self.pending.take().is_some() {
                        self.loader.cancel();
                    }
                }
            }
            WM_TIMER if w == 3 => {
                self.tools.phase = !self.tools.phase;
                self.redraw = true
            }
            WM_TIMER if w == 2 => {
                if self.tools.slide != 0
                    && !self.palette.active
                    && self.want.is_none()
                    && !self.tools.gallery
                    && self.tools.panel == 0
                {
                    self.step(1)
                }
            }
            WM_TIMER if !self.paused && Instant::now() >= self.due => {
                if let Some(rx) = &self.anim {
                    match rx.try_recv() {
                        Ok(p) => {
                            self.due =
                                Instant::now() + std::time::Duration::from_millis(p.delay as u64);
                            self.shown = Some(Surface::new(p, self.light));
                            self.redraw = true
                        }
                        Err(TryRecvError::Disconnected) => {
                            if let Some(p) = self.tools.before_movie.take() {
                                self.shown = Some(Surface::new(p, self.light));
                                self.redraw = true
                            }
                            KillTimer(h, 1);
                            self.anim = None
                        }
                        _ => {}
                    }
                }
            }
            WM_KEYDOWN => {
                let ctrl = GetKeyState(17) < 0;
                let shift = GetKeyState(16) < 0;
                if w == 75 && ctrl {
                    self.command(238);
                    return;
                }
                let combo = w + (ctrl as usize) * 256 + (shift as usize) * 512;
                if w == 27 && self.tools.capture.is_some() {
                    self.tools.capture = None;
                    self.msg.clear();
                    self.redraw = true;
                    return;
                }
                if self.tools.capture == Some(0) {
                    if matches!(w, 119 | 112) {
                        return;
                    }
                    if l & (1 << 30) != 0 {
                        return;
                    }
                    if matches!(w, 16 | 17 | 18 | 91 | 92) {
                        return;
                    }
                    self.tools.capture = Some(combo);
                    self.msg = "Теперь выберите команду в меню • Esc для отмены".into();
                    self.redraw = true;
                    return;
                }
                if self.tools.capture.is_some() {
                    return;
                }
                if w != 27 && self.tools.capture.is_none() {
                    if let Some(&id) = self.tools.keys.get(&combo) {
                        self.command(id);
                        return;
                    }
                }
                let id = match w {
                    27 if self.tools.picker => {
                        self.tools.picker = false;
                        self.msg.clear();
                        self.redraw = true;
                        return;
                    }
                    115 => 195,
                    116 if shift => 196,
                    117 => 198,
                    219 => 199,
                    221 => 200,
                    71 if ctrl => 189,
                    80 if ctrl && shift => 194,

                    88 if ctrl => 155,
                    46 if shift => 156,
                    46 => 78,
                    8 if shift => 159,
                    8 => 158,
                    27 if self.tools.hidden && self.comparison.is_none() => 135,
                    120 => 135,
                    38 | 40 => {
                        self.pan.1 += if w == 38 {
                            self.unit(90)
                        } else {
                            -self.unit(90)
                        };
                        self.redraw = true;
                        return;
                    }
                    36 if ctrl => 153,
                    35 if ctrl => 154,
                    77 if shift => 111,
                    77 => 110,
                    119 => 113,
                    118 => 112,

                    27 if self.tools.panel != 0 => {
                        self.tools.panel = 0;
                        self.redraw = true;
                        return;
                    }
                    27 if self.tools.gallery => 40,
                    27 if self.comparison.is_some() => {
                        self.end_comparison();
                        return;
                    }
                    27 if self.tools.slide != 0 => 42,
                    48..=53 if ctrl => 90 + w - 48,
                    87 if ctrl => 98,
                    71 => 40,
                    70 if ctrl => 41,
                    68 if shift && !ctrl => 251,
                    68 => 43,
                    83 if !ctrl => 42,
                    90 if ctrl => 55,
                    89 if ctrl => 56,
                    80 if ctrl => 75,
                    113 => 79,
                    78 if ctrl => 81,
                    84 if ctrl => 83,
                    9 if ctrl => 84,
                    37 | 39 if ctrl || shift => {
                        return self
                            .step(if w == 37 { -1 } else { 1 } * if ctrl { 100 } else { 10 })
                    }
                    79 => 1,
                    83 if ctrl && shift => 2,
                    83 if ctrl => 192,
                    67 if ctrl => {
                        if shift {
                            4
                        } else {
                            3
                        }
                    }
                    67 => 19,
                    116 => 6,
                    37 | 33 => 10,
                    39 | 34 => 11,
                    48 | 96 => 12,
                    49 | 97 => 13,
                    187 | 107 => 14,
                    189 | 109 => 15,
                    122 => 16,
                    123 => 249,
                    27 if self.full.is_some() => 16,
                    32 => 17,
                    66 if shift && !ctrl => 250,
                    66 => 18,
                    82 => {
                        if shift {
                            22
                        } else {
                            21
                        }
                    }
                    72 if shift && !ctrl && self.comparison_id() == 250 => 213,
                    72 => 23,
                    86 if ctrl => 87,
                    86 => 24,
                    73 => 25,
                    112 => 30,
                    36 => return self.select(0),
                    35 => return self.select(self.list.len().saturating_sub(1)),
                    _ => return,
                };
                self.command(id)
            }
            _ => {}
        }
    }
    fn nav_at(&self, x: i32, y: i32) -> usize {
        if self.tools.panel != 0
            || self.tools.gallery
            || self.list.len() < 2
            || y >= self.area().2
            || x < 0
            || y < 0
        {
            return 0;
        }
        let w = self.size().0;
        let edge = if self.tools.opt.click {
            w / 4
        } else if self.tools.opt.hover_nav {
            self.unit(56)
        } else {
            0
        };
        if x < edge {
            10
        } else if x >= w - edge {
            11
        } else {
            0
        }
    }
    unsafe fn paint(&self) {
        let (w, h) = self.size();
        if w < 1 || h < 1 {
            return;
        }
        let colors = theme::current();
        if !self.is_home() {
            home::release();
        }
        let dc = GetDC(self.h);
        let hw = self.gpu.borrow_mut().begin(self, w, h, self.area().2);
        let d = if let Some(d) = hw {
            *self.back.borrow_mut() = Back::default();
            d
        } else {
            self.back.borrow_mut().get(dc, w, h)
        };
        let saved_dc = SaveDC(d);
        let (x, a, b) = self.area();
        let fill = |top, color| {
            let brush = CreateSolidBrush(color);
            FillRect(
                d,
                &RECT {
                    left: 0,
                    top,
                    right: w,
                    bottom: h,
                },
                brush,
            );
            DeleteObject(brush);
        };
        if hw.is_none() {
            fill(
                0,
                if self.shown.is_some() && !self.tools.gallery && !self.tools.opt.constrain {
                    self.tools.opt.color
                } else {
                    bgr(colors.panel)
                },
            );
        }
        let font = CreateFontW(
            -self.unit(16),
            0,
            0,
            0,
            500,
            0,
            0,
            0,
            1,
            0,
            0,
            5,
            0,
            wide("Segoe UI").as_ptr(),
        );
        let prev = SelectObject(d, font);
        SetBkMode(d, 1);
        let label = |s: &str, left, top, right, bottom, color, center: bool| {
            SetTextColor(d, color);
            let mut r = RECT {
                left,
                top,
                right,
                bottom,
            };
            DrawTextW(
                d,
                wide(s).as_ptr(),
                -1,
                &mut r,
                DT_SINGLELINE
                    | DT_VCENTER
                    | DT_END_ELLIPSIS
                    | DT_NOPREFIX
                    | if center { DT_CENTER } else { 0 },
            );
        };
        let draw = |s: &Surface, left: i32, width: i32, k: f64, pan: (i32, i32)| {
            if hw.is_some() {
                return;
            }
            let (u, v) = s.dims();
            let p = ((u as f64 * k).round() as i32).max(1);
            let q = ((v as f64 * k).round() as i32).max(1);
            let left = if self.tools.opt.rtl && x > 0 {
                if left == 0 {
                    x
                } else {
                    0
                }
            } else {
                left
            };
            let saved = SaveDC(d);
            if self.tools.opt.constrain {
                bar::boxfill(
                    d,
                    left + ((width - p) / 2 + pan.0).max(0),
                    ((b - q) / 2 + pan.1).max(0),
                    left + ((width + p) / 2 + pan.0).min(width),
                    ((b + q) / 2 + pan.1).min(b),
                    self.tools.opt.color,
                    0,
                )
            }
            IntersectClipRect(d, left, 0, left + width, b);
            SetStretchBltMode(
                d,
                if !self.tools.opt.nearest && k < 1. {
                    HALFTONE
                } else {
                    COLORONCOLOR
                },
            );
            StretchDIBits(
                d,
                left + (width - p) / 2 + pan.0,
                (b - q) / 2 + pan.1,
                p,
                q,
                0,
                0,
                u,
                v,
                s.pixels().as_ptr().cast(),
                (&s.frame_info() as *const FrameInfo).cast(),
                DIB_RGB_COLORS,
                SRCCOPY,
            );
            RestoreDC(d, saved);
        };
        if !self.tools.gallery {
            if let Some(s) = &self.pin {
                if !self.tools.blink && self.comparison.is_none() {
                    if self.tools.sync {
                        draw(s, 0, x - 1, self.scale(), self.pan)
                    } else {
                        draw(s, 0, x - 1, fit(s, x - 1, b), (0, 0))
                    }
                }
            }
        }
        let mut status = self.msg.clone();
        if self.tools.gallery {
            let cw = w / 4;
            let ch = b / 3;
            for i in 0..12 {
                let idx = self.tools.start + i;
                let Some(k) = self.list.get(idx) else { break };
                let l = (i % 4) as i32 * cw;
                let top = (i / 4) as i32 * ch;
                let card = if idx == self.index {
                    bar::boxfill(
                        d,
                        l + 2,
                        top + 2,
                        l + cw - 2,
                        top + ch - 2,
                        bgr(colors.accent),
                        14,
                    );
                    mix(colors.button, colors.accent, 18)
                } else {
                    colors.button
                };
                bar::boxfill(d, l + 4, top + 4, l + cw - 4, top + ch - 4, bgr(card), 12);
                if let Some(Some(v)) = self.tools.thumbs.get(i) {
                    draw(
                        v,
                        l,
                        cw,
                        fit(v, cw - 16, ch - self.unit(46)),
                        (0, top + (ch - b) / 2 - self.unit(13)),
                    )
                }
                label(
                    &k.name(),
                    l + 8,
                    top + ch - self.unit(33),
                    l + cw - 8,
                    top + ch - 4,
                    bgr(readable(colors.text, card)),
                    true,
                )
            }
            status = format!(
                "{}–{} / {}     Колесо мыши — страницы",
                self.tools.start + 1,
                (self.tools.start + 12).min(self.list.len()),
                self.list.len()
            )
        } else if let Some(text) = self.paint_comparison(d, w, b, &draw) {
            status = text;
        } else if let Some(s) = &self.shown {
            let s = if self.tools.blink && self.tools.phase {
                self.pin.as_ref().unwrap_or(s)
            } else {
                s
            };
            draw(
                s,
                x,
                a,
                if let Some((w, _)) = s.pic.source {
                    self.scale() * w as f64 / s.pic.buf.width() as f64
                } else {
                    self.scale()
                },
                self.pan,
            );
            let (u, v) = s.native_dims();
            status = format!(
                "{} / {}     {} × {}     {:.1}%     {}   {}",
                self.index + 1,
                self.list.len(),
                u,
                v,
                self.scale() * 100.,
                self.msg,
                self.item().map(Item::name).unwrap_or_default()
            )
        } else if let Some(old) = self.previous.as_ref().filter(|_| self.want.is_some()) {
            draw(old, x, a, fit(old, a, b), (0, 0));
        } else {
            if self.is_home() {
                self.home(d, w, h);
            } else {
                label(
                    &self.msg,
                    x + 10,
                    b / 2 - self.unit(24),
                    w - 10,
                    b / 2 + self.unit(24),
                    bgr(readable(colors.text, colors.panel)),
                    true,
                );
            }
        }
        if let Some(n) = self.item().and_then(|i| self.tools.stars.get(&i.path)) {
            status = format!("{}    {status}", "★".repeat(*n as usize))
        }
        if self.is_home() {
            self.bar(d);
        } else if b < h {
            let mut b = b;
            fill(b, bgr(colors.panel));
            if self.tools.strip && !self.tools.gallery {
                let cw = w / 12;
                let sh = self.unit(90);
                for (j, s) in self.tools.thumbs.iter().enumerate() {
                    let l = j as i32 * cw;
                    if self.tools.start + j == self.index {
                        bar::boxfill(d, l, b, l + cw, b + sh, bgr(colors.accent), 8)
                    }
                    if let Some(s) = s {
                        let (u, v) = s.dims();
                        let k = fit(s, cw - 8, sh - 8);
                        let a = (u as f64 * k) as i32;
                        let c = (v as f64 * k) as i32;
                        SetStretchBltMode(d, HALFTONE);
                        StretchDIBits(
                            d,
                            l + (cw - a) / 2,
                            b + (sh - c) / 2,
                            a,
                            c,
                            0,
                            0,
                            u,
                            v,
                            s.pixels().as_ptr().cast(),
                            (&s.frame_info() as *const FrameInfo).cast(),
                            DIB_RGB_COLORS,
                            SRCCOPY,
                        );
                    }
                }
                b += sh;
            }
            if self.tools.panel == 0 && self.msg.is_empty() {
                let hint = match self.tools.hover {
                    100 => Some("Ещё"),
                    238 => Some("Найти команду    Ctrl+K"),
                    id => COMMANDS.iter().find(|item| item.1 == id).map(|item| item.2),
                };
                if let Some(t) = hint {
                    status = t.to_owned();
                }
            }
            label(
                &status,
                self.unit(16),
                b,
                w - 12,
                b + self.unit(34),
                bgr(colors.muted()),
                false,
            );
            self.bar(d);
        }
        if self.tools.opt.hover_nav {
            let (mx, my) = self.tools.opt.mouse;
            let id = self.nav_at(mx, my);
            if id != 0 && !self.divider_hit(mx, my) {
                let l = if id == 10 {
                    self.unit(8)
                } else {
                    w - self.unit(48)
                };
                bar::boxfill(
                    d,
                    l,
                    b / 2 - 25,
                    l + self.unit(40),
                    b / 2 + 25,
                    bgr(colors.hover),
                    16,
                );
                label(
                    if id == 10 { "←" } else { "→" },
                    l,
                    b / 2 - 25,
                    l + self.unit(40),
                    b / 2 + 25,
                    bgr(readable(colors.text, colors.hover)),
                    true,
                )
            }
        }
        if self.tools.opt.popup_zoom && self.zoom > 0. {
            bar::boxfill(d, w / 2 - 50, 12, w / 2 + 50, 48, bgr(colors.button), 14);
            label(
                &format!("{:.1}%", self.scale() * 100.),
                w / 2 - 50,
                12,
                w / 2 + 50,
                48,
                bgr(readable(colors.accent, colors.button)),
                true,
            )
        }
        self.draw_palette(d);
        if hw.is_none() {
            BitBlt(dc, 0, 0, w, h, d, 0, 0, SRCCOPY);
        }
        SelectObject(d, prev);
        DeleteObject(font);
        RestoreDC(d, saved_dc);
        if hw.is_some() && !self.gpu.borrow_mut().present() {
            PostMessageW(self.h, REDRAW, 0, 0);
        }
        ReleaseDC(self.h, dc);
    }
}
fn fit(s: &Surface, w: i32, h: i32) -> f64 {
    let (u, v) = s.dims();
    (w.max(1) as f64 / u as f64)
        .min(h.max(1) as f64 / v as f64)
        .min(1.)
}
unsafe fn icon() -> HICON {
    LoadIconW(GetModuleHandleW(null()), 1usize as *const u16)
}
pub fn run() {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let inst = GetModuleHandleW(null());
        let name = wide("WVStandalone7");
        let mut class: WNDCLASSW = zeroed();
        class.hInstance = inst;
        class.lpszClassName = name.as_ptr();
        class.lpfnWndProc = Some(proc);
        class.style = CS_DBLCLKS | CS_HREDRAW | CS_VREDRAW;
        class.hIcon = icon();
        class.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        RegisterClassW(&class);
        let w = GetSystemMetrics(0);
        let y = GetSystemMetrics(1);
        let h = CreateWindowExW(
            0,
            name.as_ptr(),
            wide("Wanned View").as_ptr(),
            WS_OVERLAPPEDWINDOW,
            w / 10,
            y / 10,
            w * 4 / 5,
            y * 4 / 5,
            null_mut(),
            null_mut(),
            inst,
            null(),
        );
        if h.is_null() {
            popup(h, "Не удалось создать окно");
            return;
        }
        theme::listen(windows::Win32::Foundation::HWND(h));
        DragAcceptFiles(h, 1);
        ShowWindow(h, SW_SHOW);
        let _com = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
        );
        let mut app = App::new(h);
        app.tools.restore();
        let start = app.startup();
        if let Some(p) = std::env::args_os()
            .nth(1)
            .or_else(|| start.map(PathBuf::into_os_string))
        {
            app.open(p.into())
        }
        let mut msg = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if msg.message == WM_SYSCOMMAND
                || msg.message == WM_CLOSE
                || msg.message == WM_EXITSIZEMOVE
            {
                app.remember_bounds()
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
            while let Some((m, w, l)) = EVENTS.with(|q| q.borrow_mut().pop_front()) {
                app.event(m, w, l)
            }
            if app.redraw && IsWindow(h) != 0 && IsIconic(h) == 0 {
                app.check_comparison();
                app.paint();
                app.redraw = false
            }
        }
    }
}
