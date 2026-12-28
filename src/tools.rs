#[path = "port.rs"]
mod port;
use super::*;
struct Input {
    caption: String,
    value: String,
}
unsafe extern "system" fn prompt(h: HWND, m: u32, w: usize, l: isize) -> isize {
    if m == WM_INITDIALOG {
        SetWindowLongPtrW(h, GWLP_USERDATA, l);
        let v = &*(l as *const Input);
        SetWindowTextW(h, wide(&v.caption).as_ptr());
        SetDlgItemTextW(h, 101, wide(&v.value).as_ptr());
        SetDlgItemTextW(h, 2, wide(if theme::english() { "Cancel" } else { "Отмена" }).as_ptr());
        return 1;
    }
    if m == WM_COMMAND {
        match w & 65535 {
            1 => {
                let mut a = [0; 1024];
                let n = GetDlgItemTextW(h, 101, a.as_mut_ptr(), 1024);
                let v = GetWindowLongPtrW(h, GWLP_USERDATA) as *mut Input;
                if !v.is_null() {
                    (*v).value = String::from_utf16_lossy(&a[..n as usize]);
                }
                EndDialog(h, 1);
                return 1;
            }
            2 => {
                EndDialog(h, 0);
                return 1;
            }
            _ => {}
        }
    }
    0
}
pub(super) unsafe fn ask(h: HWND, title: &str, value: &str) -> Option<String> {
    let mut q = Input {
        caption: title.into(),
        value: value.into(),
    };
    (DialogBoxParamW(
        GetModuleHandleW(null()),
        2usize as *const u16,
        h,
        Some(prompt),
        &mut q as *mut Input as isize,
    ) == 1)
        .then_some(q.value)
}
fn profile(k: &str) -> PathBuf {
    let p = theme::profile();
    let _ = std::fs::create_dir_all(&p);
    p.join(k)
}
fn paths(k: &str) -> Vec<PathBuf> {
    std::fs::read_to_string(profile(k))
        .unwrap_or_default()
        .lines()
        .map(PathBuf::from)
        .collect()
}
fn record(k: &str, p: &std::path::Path, toggle: bool) -> bool {
    let mut v = paths(k);
    let add = !toggle || !v.iter().any(|x| x == p);
    v.retain(|x| x != p);
    if add {
        v.insert(0, p.into())
    }
    if !toggle {
        v.truncate(60)
    }
    let _ = std::fs::write(
        profile(k),
        v.iter()
            .map(|x| x.to_string_lossy())
            .collect::<Vec<_>>()
            .join("\n"),
    );
    add
}
#[derive(Default)]
pub(super) struct Tools {
    pub opt: port::Options,
    pub picker: bool,
    pub stars: std::collections::HashMap<PathBuf, u8>,
    pub no_loop: bool,
    pub fullpath: bool,
    pub capture: Option<usize>,
    pub keys: std::collections::HashMap<usize, usize>,
    pub sync: bool,
    pub blink: bool,
    pub phase: bool,
    pub before_movie: Option<Arc<Pic>>,
    pub progress: bool,
    pub hidden: bool,
    pub lang: String,
    pub recent: Vec<PathBuf>,
    pub histpos: usize,
    pub scroll: bool,
    pub strip: bool,
    pub descending: bool,
    pub panel: usize,
    pub hover: usize,
    pub slide: u32,
    pub gallery: bool,
    pub start: usize,
    pub thumbs: Vec<Option<Surface>>,
    pub generation: Arc<std::sync::atomic::AtomicU64>,
    pub undo: Vec<Arc<Pic>>,
    pub redo: Vec<Arc<Pic>>,
    pub top: bool,
    pub history: bool,
    pub batch: bool,
    pub tabs: Vec<PathBuf>,
    pub cursor: usize,
}
use std::sync::atomic::Ordering::Relaxed;
impl App {
    pub(super) fn page(&mut self, start: usize) {
        if self.list.is_empty() {
            return;
        }
        self.tools.start = start.min(self.list.len() - 1) / 12 * 12;
        self.tools.gallery = true;
        self.tools.panel = 0;
        self.redraw = true;
        self.tools.thumbs = (0..12).map(|_| None).collect();
        let generation = self.tools.generation.clone();
        let ver = generation.fetch_add(1, Relaxed) + 1;
        let epoch = THUMB_EPOCH.load(Relaxed);
        let root = if self.tools.history {
            thumb_root()
        } else {
            PathBuf::new()
        };
        let files = self
            .list
            .iter()
            .skip(self.tools.start)
            .take(12)
            .cloned()
            .collect::<Vec<_>>();
        let tx = self.tx.clone();
        let h = self.h as usize;
        let task = Box::new(move || {
            for (i, k) in files.iter().enumerate() {
                if generation.load(Relaxed) != ver {
                    break;
                }
                if let Ok(Ok(thumb)) = std::panic::catch_unwind(|| gallery_pic(k, &root, epoch)) {
                    if generation.load(Relaxed) != ver {
                        break;
                    }
                    if tx.send(Reply::Thumb(ver, i, thumb)).is_err() {
                        break;
                    }
                    wake(h)
                }
            }
        });
        *self.gallery_work.lock().unwrap_or_else(|e| e.into_inner()) = Some(task);
        let _ = self.gallery_wake.try_send(());
    }
    pub(super) fn hide_grid(&mut self) {
        self.tools.gallery = false;
        self.tools.thumbs.clear();
        self.tools.generation.fetch_add(1, Relaxed);
        self.redraw = true
    }
    pub(super) fn history_push(&mut self) {
        if let Some(s) = &self.shown {
            self.tools.undo.push(s.pic.clone());
            while self.tools.undo.len() > 1
                && self.tools.undo.iter().map(|p| p.buf.len()).sum::<usize>() > 32 << 20
            {
                self.tools.undo.remove(0);
            }
            self.tools.redo.clear()
        }
    }
    pub(super) unsafe fn replace_view(&mut self, p: Arc<Pic>) {
        self.anim = None;
        self.tools.before_movie = None;
        KillTimer(self.h, 1);
        self.shown = Some(Surface::new(p, self.light));
        self.zoom = 0.;
        self.pan = (0, 0);
        self.redraw = true
    }
    pub(super) unsafe fn tool(&mut self, id: usize) {
        let h = self.h;
        let item = self.item().cloned();
        let pic = self.shown.as_ref().map(|s| s.pic.clone());
        let t = &mut self.tools;
        match id {
            191..=248 => self.more(id),
            190 => {
                if let Some(k) = item {
                    match k.data().and_then(|b| axaml(&b)) {
                        Ok(s) => {
                            text_clip(h, &s);
                            self.msg = "AXAML скопирован".into()
                        }
                        Err(e) => popup(h, &e.to_string()),
                    }
                }
            }
            160..=181 => {
                if let Some(p) = pic {
                    let (label, default) = match id {
                        160 => ("Угол от −360 до 360°", "20"),
                        165 => ("Экспозиция от −6 до 6 EV", "0.5"),
                        166 => ("Гамма от 0.1 до 5", "1.2"),
                        176 => ("Радиус от 0.5 до 6", "2"),
                        177 => ("Уровни от 2 до 256", "6"),
                        178..=180 => ("Баланс R G B от −100 до 100", "10 0 -10"),
                        _ => ("Сила эффекта от −100 до 100", "25"),
                    };
                    if let Some(a) = ask(h, label, default) {
                        self.edit_async(p, id, a);
                    }
                }
            }
            186 => {
                if let Some(p) = dialog(h, false) {
                    match read(&Item::file(p)) {
                        Ok(v) => {
                            self.pin = Some(Surface::new(Arc::new(v), self.light));
                            self.command(12)
                        }
                        Err(e) => popup(h, &e.to_string()),
                    }
                }
            }
            187 => self.command(1),
            188 => t.scroll = !t.scroll,
            189 => {
                t.strip = !t.strip;
                if t.strip {
                    self.page(self.index);
                    self.tools.gallery = false
                } else {
                    self.hide_grid()
                }
            }
            157 => {
                if let Some(l) = ask(h, "Язык основных команд • код языка", &t.lang)
                {
                    let l = l.trim();
                    if l == "ru" || super::lang::label(l, 1).is_some() {
                        t.lang = l.to_owned();
                        let _ = std::fs::write(profile("lang"), l);
                    } else {
                        popup(h,"ru en de fr es it zh-CN zh-TW ja ko pl pt-br tr ar ca da he hu nl ro sl sr-Cyrl sr-Latn sv vi")
                    }
                }
            }
            158 | 159 => {
                if t.recent.is_empty() {
                    t.recent = paths("history");
                    t.histpos = t
                        .recent
                        .iter()
                        .position(|p| Some(p) == item.as_ref().map(|k| &k.path))
                        .unwrap_or(0)
                }
                if !t.recent.is_empty() {
                    t.histpos = if id == 158 {
                        (t.histpos + 1) % t.recent.len()
                    } else {
                        (t.histpos + t.recent.len() - 1) % t.recent.len()
                    };
                    let p = t.recent[t.histpos].clone();
                    self.open(p)
                }
            }
            135 => {
                t.hidden = !t.hidden;
            }
            136 => {
                if let Some(s) = self.shown.as_ref() {
                    let (u, v) = s.dims();
                    let w = GetSystemMetrics(0);
                    let y = GetSystemMetrics(1);
                    let k = (w as f64 * 0.9 / u as f64)
                        .min(y as f64 * 0.8 / v as f64)
                        .min(1.);
                    let mut r = RECT {
                        left: 0,
                        top: 0,
                        right: ((u as f64 * k) as i32).max(360),
                        bottom: (v as f64 * k) as i32 + self.unit(88),
                    };
                    AdjustWindowRectExForDpi(&mut r, WS_OVERLAPPEDWINDOW, 0, 0, GetDpiForWindow(h));
                    let (a, b) = (r.right - r.left, r.bottom - r.top);
                    ShowWindow(h, SW_RESTORE);
                    SetWindowPos(h, null_mut(), (w - a) / 2, (y - b) / 2, a, b, SWP_NOZORDER);
                    self.command(12)
                }
            }
            137..=142 => {
                if let Some(i) = item {
                    if i.entry.is_some() {
                        popup(h, "Сначала сохраните кадр из архива.");
                        return;
                    }
                    if MessageBoxW(
                        h,
                        wide(if id == 142 {
                            "Установить снимок на экран блокировки?"
                        } else {
                            "Изменить фон рабочего стола?"
                        })
                        .as_ptr(),
                        wide("Wanned View").as_ptr(),
                        MB_YESNO | MB_DEFBUTTON2,
                    ) == IDYES
                    {
                        let hwnd = h as usize;
                        let tx = self.tx.clone();
                        thread::spawn(move || {
                            let result = background(i.path, id)
                                .map(|_| "Фон изменён".to_string())
                                .unwrap_or_else(|e| format!("Windows не применила фон. {e}"));
                            let _ = tx.send(Reply::Notice(result));
                            wake(hwnd);
                        });
                    }
                }
            }
            143 => {
                t.progress = !t.progress;
                self.task_progress()
            }
            144..=146 => {
                let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default())
                    .join("WVStandalone7");
                let _ = std::fs::create_dir_all(&local);
                if std::fs::write(
                    local.join("location"),
                    match id {
                        144 => "local",
                        145 => "portable",
                        _ => "roaming",
                    },
                )
                .is_ok()
                {
                    theme::preview(theme::load());
                    let prefs = prefs();
                    t.restore();
                    t.lang = prefs.lang;
                    t.stars = prefs.stars;
                    t.keys = prefs.keys;
                    t.history = prefs.history;
                    popup(
                        h,
                        &format!("Активная папка настроек\n{}", profile("").display()),
                    )
                }
            }
            147 => {
                if MessageBoxW(
                    h,
                    wide("Сбросить настройки и сочетания клавиш? Оценки и избранное сохранятся.")
                        .as_ptr(),
                    wide("Wanned View").as_ptr(),
                    MB_YESNO | MB_DEFBUTTON2,
                ) == IDYES
                {
                    t.lang = "ru".into();
                    for name in ["keys", "remember", "settings", "lang", "theme.ini", "resume-v9", "player-v9.ini"] {
                        let _ = std::fs::remove_file(profile(name));
                    }
                    theme::preview(theme::load());
                    t.restore();
                    t.history = false;
                    t.keys.clear();
                    t.no_loop = false;
                    t.fullpath = false;
                    t.sync = false;
                    t.progress = false;
                    self.task_progress();
                    if self.light {
                        self.command(19)
                    }
                }
            }
            148 => {
                if let Some(p) = paths("history").into_iter().find(|v| v.is_file()) {
                    self.open(p)
                } else {
                    popup(h, "Иcтория пуста")
                }
            }
            149 => {
                t.recent.clear();
                clear_thumbs();
                let _ = std::fs::remove_file(profile("resume-v9"));
                let _ = std::fs::remove_file(profile("history"));
                self.msg = "История очищена".into()
            }
            150 => {
                if let Some(i) = item {
                    if i.entry.is_none() {
                        let mut ex: SHELLEXECUTEINFOW = zeroed();
                        ex.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
                        ex.fMask = SEE_MASK_INVOKEIDLIST;
                        let verb = wide("properties");
                        let file = wide(&i.path);
                        ex.lpVerb = verb.as_ptr();
                        ex.lpFile = file.as_ptr();
                        ex.hwnd = h;
                        ex.nShow = SW_SHOW;
                        ShellExecuteExW(&mut ex);
                    }
                }
            }
            151 => {
                let mut n = 0;
                if let Some(path) = self.item().and_then(|i| i.path.parent()) {
                    if let Ok(v) = std::fs::read_dir(path) {
                        n = v
                            .filter_map(|f| f.ok())
                            .filter(|f| supported(&f.path()))
                            .count()
                    }
                }
                popup(
                    h,
                    &format!("В папке изображений — {n}\nВ списке — {}", self.list.len()),
                )
            }
            152 => self.select(self.index),
            153 => {
                self.pan.1 = 0;
                self.pan.0 = 0;
                self.zoom = 1.;
                if let Some(s) = &self.shown {
                    self.pan.1 = (s.dims().1 - self.area().2).max(0) / 2
                }
            }
            154 => {
                self.command(153);
                self.pan.1 = -self.pan.1
            }
            110 => {
                if let Some(i) = item {
                    if let Some(old) = t.before_movie.take() {
                        self.replace_view(old)
                    } else {
                        self.movie_start(i, false)
                    }
                }
            }
            111 => {
                if let Some(i) = item {
                    let data = match movie(&i) {
                        Ok(data) => data,
                        Err(e) => {
                            popup(h, &e.to_string());
                            return;
                        }
                    };
                    let mut buf = vec![0u16; 32768];
                    let mut of: OPENFILENAMEW = zeroed();
                    let filter = wide("Видео\0*.mp4\0\0");
                    let def = wide("mp4");
                    of.lStructSize = size_of::<OPENFILENAMEW>() as u32;
                    of.hwndOwner = h;
                    of.lpstrFilter = filter.as_ptr();
                    of.lpstrFile = buf.as_mut_ptr();
                    of.nMaxFile = 32768;
                    of.Flags = OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
                    of.lpstrDefExt = def.as_ptr();
                    if GetSaveFileNameW(&mut of) != 0 {
                        use std::io::Write;
                        let path = OsString::from_wide(
                            &buf[..buf.iter().position(|&n| n == 0).unwrap_or(0)],
                        );
                        if let Err(e) =
                            std::fs::File::create_new(path).and_then(|mut f| f.write_all(&data))
                        {
                            popup(h, &e.to_string())
                        } else {
                            self.msg = "Видео сохранено".into()
                        }
                    }
                }
            }
            112 => {
                if let Some(s) = &self.shown {
                    let v = Preview { s, w: 210, h: 297 };
                    if DialogBoxParamW(
                        GetModuleHandleW(null()),
                        3usize as *const u16,
                        h,
                        Some(preview_proc),
                        &v as *const _ as isize,
                    ) == 1
                    {
                        print_frame(h, s)
                    }
                }
            }
            113 => {
                t.capture = Some(0);
                self.msg =
                    "Нажмите сочетание клавиш, затем выберите команду мышью. Esc — отмена".into()
            }
            114 => {
                if MessageBoxW(
                    h,
                    wide("Удалить пользовательские сочетания клавиш?").as_ptr(),
                    wide("Wanned View").as_ptr(),
                    MB_YESNO | MB_DEFBUTTON2,
                ) == IDYES
                {
                    t.keys.clear();
                    t.capture = None;
                    let _ = std::fs::remove_file(profile("keys"));
                    self.msg.clear()
                }
            }
            115 => {
                let _ = std::process::Command::new("explorer.exe")
                    .arg(profile("keys").parent().unwrap())
                    .spawn();
            }
            116 => t.sync = !t.sync,
            117 => {
                if t.blink {
                    t.blink = false;
                    KillTimer(h, 3);
                } else if self.pin.is_some() {
                    t.blink = true;
                    t.phase = false;
                    SetTimer(h, 3, t.opt.interval, None);
                } else {
                    popup(h, "Закрепите кадр клавишей B")
                }
            }
            118 => {
                if self.pin.is_some() && self.shown.is_some() {
                    std::mem::swap(&mut self.pin, &mut self.shown);
                    self.anim = None;
                    t.before_movie = None;
                    KillTimer(h, 1);
                }
            }
            119..=122 => {
                if let Some(k) = item {
                    if let Some(p) = sibling(&k, id >= 121, id % 2 == 0) {
                        self.open(p)
                    }
                }
            }
            123 => {
                let mut r = zeroed();
                GetWindowRect(h, &mut r);
                let mut m: MONITORINFO = zeroed();
                m.cbSize = size_of::<MONITORINFO>() as u32;
                GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut m);
                let a = m.rcWork;
                SetWindowPos(
                    h,
                    null_mut(),
                    (a.left + a.right - r.right + r.left) / 2,
                    (a.top + a.bottom - r.bottom + r.top) / 2,
                    0,
                    0,
                    SWP_NOZORDER | SWP_NOSIZE,
                );
            }
            124..=126 => {
                ShowWindow(
                    h,
                    match id {
                        124 => SW_MAXIMIZE,
                        125 => SW_MINIMIZE,
                        _ => SW_RESTORE,
                    },
                );
            }
            127 => {
                if let Some(i) = item {
                    if let Ok(v) = i.data() {
                        use base64::Engine;
                        if v.len() <= 32 << 20 {
                            text_clip(h, &base64::engine::general_purpose::STANDARD.encode(v));
                            self.msg = "Base64 скопирован".into()
                        } else {
                            popup(h, "Лимит буфера Base64 — 32 МиБ")
                        }
                    }
                }
            }
            128 => {
                if let Some(i) = item {
                    if ext(std::path::Path::new(&i.name())) == "svg" {
                        if let Ok(s) = i.data().and_then(|v| Ok(String::from_utf8(v)?)) {
                            text_clip(h, &s)
                        }
                    } else {
                        popup(h, "Откройте файл SVG")
                    }
                }
            }
            129 => {
                if let Ok(p) = std::env::current_exe() {
                    let mut cmd = std::process::Command::new(p);
                    if let Some(i) = item {
                        cmd.arg(i.path);
                    }
                    if cmd.spawn().is_ok() {
                        DestroyWindow(h);
                    }
                }
            }
            88 => {
                if let Some(k) = item {
                    if t.opt.deep {
                        t.opt.deep = false;
                        self.open(k.path);
                        return;
                    }
                    if k.entry.is_some() {
                        return;
                    }
                    t.opt.deep = true;
                    if let Some(root) = k.path.parent() {
                        let dir = root.to_owned();
                        self.serial += 1;
                        let n = self.serial;
                        let tx = self.tx.clone();
                        let hwnd = h as usize;
                        self.msg = "Ищу изображения…".into();
                        thread::spawn(move || {
                            let _ = tx.send(Reply::List(n, Ok(subfolders(dir))));
                            wake(hwnd)
                        });
                    }
                }
            }
            89 => t.no_loop = !t.no_loop,
            90..=95 => {
                if let Some(k) = item {
                    let n = (id - 90) as u8;
                    if n == 0 {
                        t.stars.remove(&k.path);
                    } else {
                        t.stars.insert(k.path, n);
                    }
                    let data = t
                        .stars
                        .iter()
                        .map(|(p, v)| format!("{v}\t{}\n", p.display()))
                        .collect::<String>();
                    if std::fs::write(profile("ratings"), data).is_err() {
                        popup(h, "Не удалось сохранить оценки")
                    }
                }
            }
            96 => {
                self.list.sort_by_key(|i| {
                    std::cmp::Reverse(t.stars.get(&i.path).copied().unwrap_or_default())
                });
                if matches!(id, 48 | 50..=54 | 182 | 183) && t.descending {
                    self.list.reverse()
                }
                if let Some(k) = item {
                    self.index = self.list.iter().position(|v| *v == k).unwrap_or(0)
                }
            }
            97 => {
                if let Some(k) = item {
                    t.fullpath = !t.fullpath;
                    SetWindowTextW(
                        h,
                        wide(format!(
                            "{}   —   Wanned View",
                            if t.fullpath {
                                k.path.display().to_string()
                            } else {
                                k.name()
                            }
                        ))
                        .as_ptr(),
                    );
                }
            }
            98 => {
                if let Some(p) = t.tabs.pop() {
                    t.cursor = 0;
                    self.open(p)
                }
            }
            99 | 155 => {
                if let Some(k) = item {
                    let mut v = vec![0u8; 20];
                    v[0] = 20;
                    v[16] = 1;
                    for c in wide(&k.path).into_iter().chain([0]) {
                        v.extend_from_slice(&c.to_le_bytes())
                    }
                    clip(h, &v, if id == 155 { u32::MAX } else { 15 })
                }
            }
            108 => {
                if let Some(k) = item {
                    if let Some(parent) = k.path.parent() {
                        self.open(parent.to_owned())
                    }
                }
            }
            109 => {
                self.serial += 1;
                self.list.clear();
                self.want = None;
                self.shown = None;
                self.pin = None;
                self.anim = None;
                self.msg.clear();
                self.tools.undo.clear();
                self.tools.redo.clear();
                KillTimer(h, 1);
                KillTimer(h, 2);
                self.tools.slide = 0;
                SetWindowTextW(h, wide("Wanned View").as_ptr());
            }
            100..=107 | 130..=134 => {
                t.panel = if t.panel == id { 0 } else { id };
                return;
            }
            40 => {
                if t.gallery {
                    if t.strip {
                        self.page(self.index);
                        self.tools.gallery = false
                    } else {
                        self.hide_grid()
                    }
                } else {
                    self.page(self.index)
                }
            }
            41 => {
                if let Some(s) = ask(h, "Поиск по имени файла", "") {
                    let s = s.to_lowercase();
                    if let Some(i) = (1..=self.list.len())
                        .map(|d| (self.index + d) % self.list.len())
                        .find(|i| self.list[*i].name().to_lowercase().contains(&s))
                    {
                        self.select(i)
                    } else {
                        popup(h, "Ничего не найдено")
                    }
                }
            }
            42 => {
                if t.slide != 0 {
                    KillTimer(h, 2);
                    t.slide = 0
                } else if let Some(v) = ask(h, "Слайд-шоу • интервал в секундах", "4")
                {
                    if let Ok(n) = v.parse::<u32>() {
                        t.slide = n.clamp(1, 3600);
                        SetTimer(h, 2, t.slide * 1000, None);
                    }
                }
            }
            43 => {
                if let Some(i) = item {
                    self.msg = if record("favorites", &i.path, true) {
                        "В избранном"
                    } else {
                        "Убрано из избранного"
                    }
                    .into()
                }
            }
            44 | 45 => {
                let files = paths(if id == 44 { "favorites" } else { "history" })
                    .into_iter()
                    .filter(|p| p.is_file())
                    .map(Item::file)
                    .collect::<Vec<_>>();
                if files.is_empty() {
                    popup(h, "Список пуст")
                } else {
                    self.serial += 1;
                    self.list = files;
                    self.select(0)
                }
            }
            46 => {
                t.history = !t.history;
                let _ = std::fs::write(profile("remember"), if t.history { "1" } else { "0" });
                if !t.history {
                    t.recent.clear();
                    clear_thumbs();
                    let _ = std::fs::remove_file(profile("resume-v9"));
                let _ = std::fs::remove_file(profile("history"));
                }
            }
            47 => {
                t.top = !t.top;
                SetWindowPos(
                    h,
                    if t.top { HWND_TOPMOST } else { HWND_NOTOPMOST },
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE,
                );
            }
            48..=54 | 182..=185 => {
                match id {
                    182 => self
                        .list
                        .sort_by_cached_key(|i| i.path.metadata().and_then(|v| v.accessed()).ok()),
                    183 => self.list.sort_by_cached_key(|i| capture_date(i)),
                    184 | 185 => {
                        if t.descending != (id == 185) {
                            self.list.reverse();
                            t.descending = !t.descending
                        }
                    }
                    48 => self.list.sort_by_cached_key(|i| i.name().to_lowercase()),
                    49 => {
                        self.list.reverse();
                        t.descending = !t.descending
                    }
                    50 => self
                        .list
                        .sort_by_cached_key(|i| i.path.metadata().map(|m| m.len()).unwrap_or(0)),
                    51 => self
                        .list
                        .sort_by_cached_key(|i| ext(std::path::Path::new(&i.name()))),
                    52 => self
                        .list
                        .sort_by_cached_key(|i| i.path.metadata().and_then(|m| m.modified()).ok()),
                    53 => self
                        .list
                        .sort_by_cached_key(|i| i.path.metadata().and_then(|m| m.created()).ok()),
                    _ => {
                        use std::hash::BuildHasher;
                        let r = std::collections::hash_map::RandomState::new();
                        self.list.sort_by_cached_key(|i| r.hash_one(i))
                    }
                }
                if matches!(id, 48 | 50..=54 | 182 | 183) && t.descending {
                    self.list.reverse()
                }
                if let Some(k) = item {
                    self.index = self.list.iter().position(|v| *v == k).unwrap_or(0)
                }
            }
            55 | 56 => {
                let p = if id == 55 { t.undo.pop() } else { t.redo.pop() };
                if let (Some(p), Some(old)) = (p, pic) {
                    if id == 55 {
                        t.redo.push(old)
                    } else {
                        t.undo.push(old)
                    }
                    self.replace_view(p)
                }
            }
            21..=24 | 60..=70 | 71..=73 => {
                if let Some(p) = pic {
                    let (w, y) = p.buf.dimensions();
                    if id == 21 || id == 22 || id == 70 {
                        t.opt.rotation = (t.opt.rotation
                            + if id == 21 {
                                1
                            } else if id == 22 {
                                3
                            } else {
                                2
                            })
                            % 4;
                    }
                    let arg = match id {
                        60 => ask(h, "Обрезка • X Y ширина высота", &format!("0 0 {w} {y}")),
                        61 => ask(
                            h,
                            "Ширина и высота • 0 сохраняет пропорции",
                            &format!("{w} 0"),
                        ),
                        _ => Some(String::new()),
                    };
                    if let Some(a) = arg {
                        let out: Res<RgbaImage> = if id >= 71 {
                            let Some(left) = &self.pin else {
                                popup(h, "Закрепите первый кадр клавишей B и откройте второй.");
                                return;
                            };
                            let base = t.opt.base.get_or_insert(p.clone());
                            t.opt.mode = (id - 70) as u8;
                            Ok(compare_with(
                                &left.pic.buf,
                                &base.buf,
                                id - 70,
                                t.opt.opacity,
                                t.opt.split,
                                t.opt.horizontal,
                            ))
                        } else {
                            self.edit_async(p, id, a);
                            return;
                        };
                        match out {
                            Ok(b) => {
                                self.history_push();
                                self.replace_view(Arc::new(still(b)))
                            }
                            Err(e) => popup(h, &e.to_string()),
                        }
                    }
                }
            }
            74 => {
                if !t.batch && !self.list.is_empty() {
                    if let Some(s) = ask(
                        h,
                        "Копии всех кадров • ширина (0 = исходная) и формат",
                        "1920 png",
                    ) {
                        let mut it = s.split_whitespace();
                        let (Some(Ok(w)), Some(fmt)) =
                            (it.next().map(str::parse::<u32>), it.next())
                        else {
                            return;
                        };
                        if !matches!(fmt, "jpg" | "png" | "webp" | "bmp" | "pdf" | "tiff" | "gif")
                            || w > 65535
                        {
                            popup(h, "Укажите ширину и png, jpg, bmp, pdf, gif, tiff или webp");
                            return;
                        }
                        let Some(path) = dialog(h, true) else { return };
                        let dir = path.with_extension("frames");
                        if !std::fs::create_dir(&dir).is_ok() {
                            popup(h, "Выберите новое имя папки для копий.");
                            return;
                        }
                        let tx = self.tx.clone();
                        let files = self.list.clone();
                        let handle = h as usize;
                        let fmt = fmt.to_owned();
                        t.batch = true;
                        self.msg = "Обработка…".into();
                        thread::spawn(move || {
                            let mut n = 0;
                            for (i, k) in files.iter().enumerate() {
                                if let Ok(Ok(())) = std::panic::catch_unwind(|| -> Res<()> {
                                    let p = read(k)?;
                                    let b = if w == 0 {
                                        p.buf
                                    } else {
                                        edit(&p.buf, 61, &format!("{w} 0"))?
                                    };
                                    export(dir.join(format!("{:05}.{fmt}", i + 1)), &b)
                                }) {
                                    n += 1
                                }
                            }
                            let _ = tx.send(Reply::Done(format!(
                                "Сохранено {n} из {}\n{}",
                                files.len(),
                                dir.display()
                            )));
                            wake(handle)
                        });
                    }
                }
            }
            75 => {
                if let Some(s) = &self.shown {
                    print_frame(h, s)
                }
            }
            87 => {
                if let Some(buf) = paste(h) {
                    self.history_push();
                    self.replace_view(Arc::new(still(buf)));
                    self.msg = "Буфер обмена".into()
                } else {
                    popup(h, "Нет доступного изображения в буфере обмена.")
                }
            }
            76..=77 => {
                if let Some(i) = item {
                    if i.entry.is_some() {
                        popup(h, "Откройте обычный файл вне архива.");
                        return;
                    }
                    let path = wide(&i.path);
                    ShellExecuteW(
                        h,
                        wide(match id {
                            75 => "print",
                            76 => "properties",
                            _ => "openas",
                        })
                        .as_ptr(),
                        path.as_ptr(),
                        null(),
                        null(),
                        SW_SHOW,
                    );
                }
            }
            78 | 156 => {
                if let Some(i) = item {
                    if i.entry.is_none() {
                        if MessageBoxW(
                            h,
                            wide(format!(
                                "{}\n{}",
                                if id == 156 {
                                    "Удалить навсегда без корзины?"
                                } else {
                                    "Отправить в корзину?"
                                },
                                i.path.display()
                            ))
                            .as_ptr(),
                            wide("Wanned View").as_ptr(),
                            MB_YESNO | MB_DEFBUTTON2,
                        ) != IDYES
                        {
                            return;
                        }
                        let mut path = wide(&i.path);
                        path.push(0);
                        let mut op: SHFILEOPSTRUCTW = zeroed();
                        op.hwnd = h;
                        op.wFunc = FO_DELETE;
                        op.pFrom = path.as_ptr();
                        op.fFlags = if id == 156 { 0 } else { FOF_ALLOWUNDO as u16 };
                        if SHFileOperationW(&mut op) == 0 && !i.path.exists() {
                            self.list.remove(self.index);
                            if self.list.is_empty() {
                                self.shown = None;
                                self.anim = None;
                                self.want = None;
                                KillTimer(h, 1);
                            } else {
                                self.select(self.index.min(self.list.len() - 1))
                            }
                        }
                    }
                }
            }
            79 | 80 => {
                if let Some(i) = item {
                    if i.entry.is_none() {
                        if let Some(n) = ask(
                            h,
                            if id == 79 {
                                "Новое имя"
                            } else {
                                "Имя копии"
                            },
                            &i.name(),
                        ) {
                            if n.contains(['\\', '/', ':']) || n.is_empty() {
                                return;
                            }
                            let p = i.path.with_file_name(n);
                            if p.exists() {
                                popup(h, "Такой файл уже существует");
                                return;
                            }
                            let result = if id == 79 {
                                std::fs::rename(&i.path, &p)
                            } else {
                                std::fs::copy(&i.path, &p).map(|_| ())
                            };
                            match result {
                                Ok(_) => self.open(p),
                                Err(e) => popup(h, &e.to_string()),
                            }
                        }
                    }
                }
            }
            81 => {
                if let Ok(p) = std::env::current_exe() {
                    let _ = std::process::Command::new(p).spawn();
                }
            }
            82 => {
                if let Some(i) = item {
                    if i.entry.is_none()
                        && MessageBoxW(
                            h,
                            wide("Установить исходный файл как фон рабочего стола?").as_ptr(),
                            wide("Wanned View").as_ptr(),
                            MB_YESNO,
                        ) == IDYES
                    {
                        SystemParametersInfoW(
                            SPI_SETDESKWALLPAPER,
                            0,
                            wide(&i.path).as_mut_ptr().cast(),
                            SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
                        );
                    }
                }
            }
            83 => {
                if let Some(i) = item {
                    if let Some(p) = dialog(h, false) {
                        t.tabs.push(i.path);
                        t.cursor = t.tabs.len() - 1;
                        self.open(p)
                    }
                }
            }
            84 => {
                if !t.tabs.is_empty() {
                    if let Some(i) = item {
                        let p = std::mem::replace(&mut t.tabs[t.cursor], i.path);
                        t.cursor = (t.cursor + 1) % t.tabs.len();
                        self.open(p)
                    }
                }
            }
            85 => self.open(
                PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()).join("Pictures"),
            ),
            86 => {
                ShellExecuteW(
                    h,
                    wide("open").as_ptr(),
                    wide("ms-settings:defaultapps").as_ptr(),
                    null(),
                    null(),
                    SW_SHOW,
                );
            }
            _ => {}
        }
    }
    pub(super) fn remember(&self, k: &Item) {
        if self.tools.opt.resume {
            let _ = std::fs::write(profile("last"), k.path.to_string_lossy().as_bytes());
        }
        if self.tools.history {
            record("history", &k.path, false);
        }
    }
}
pub(super) fn prefs() -> Tools {
    Tools {
        lang: std::fs::read_to_string(profile("lang")).unwrap_or_else(|_| "ru".into()),
        keys: keyfile(),
        stars: ratings(),
        history: std::fs::read_to_string(profile("remember")).unwrap_or_default() == "1",
        ..Default::default()
    }
}
unsafe fn print_frame(h: HWND, s: &Surface) {
    use windows_sys::Win32::Storage::Xps::{
        AbortDoc, EndDoc, EndPage, StartDocW, StartPage, DOCINFOW,
    };
    let mut p: PRINTDLGW = zeroed();
    p.lStructSize = size_of::<PRINTDLGW>() as u32;
    p.hwndOwner = h;
    p.Flags = PD_RETURNDC | PD_NOSELECTION | PD_NOPAGENUMS | PD_USEDEVMODECOPIESANDCOLLATE;
    p.nCopies = 1;
    if PrintDlgW(&mut p) != 0 && !p.hDC.is_null() {
        let dc = p.hDC;
        let name = wide("Wanned View");
        let mut doc: DOCINFOW = zeroed();
        doc.cbSize = size_of::<DOCINFOW>() as i32;
        doc.lpszDocName = name.as_ptr();
        let pv = Preview {
            s,
            w: GetDeviceCaps(dc, HORZRES as i32).max(1),
            h: GetDeviceCaps(dc, VERTRES as i32).max(1),
        };
        if DialogBoxParamW(
            GetModuleHandleW(null()),
            3usize as *const u16,
            h,
            Some(preview_proc),
            &pv as *const _ as isize,
        ) == 1
            && StartDocW(dc, &doc) > 0
        {
            let w = GetDeviceCaps(dc, HORZRES as i32);
            let y = GetDeviceCaps(dc, VERTRES as i32);
            let (u, v) = s.dims();
            let k = (w as f64 / u as f64).min(y as f64 / v as f64);
            let (a, b) = ((u as f64 * k) as i32, (v as f64 * k) as i32);
            if StartPage(dc) > 0
                && StretchDIBits(
                    dc,
                    (w - a) / 2,
                    (y - b) / 2,
                    a,
                    b,
                    0,
                    0,
                    u,
                    v,
                    s.pixels().as_ptr().cast(),
                    (&s.frame_info() as *const FrameInfo).cast(),
                    DIB_RGB_COLORS,
                    SRCCOPY,
                ) > 0
                && EndPage(dc) > 0
            {
                EndDoc(dc);
            } else {
                AbortDoc(dc);
                popup(h, "Ошибка печати")
            }
        }
        DeleteDC(dc);
    }
    for m in [p.hDevMode, p.hDevNames] {
        if !m.is_null() {
            GlobalFree(m);
        }
    }
}
unsafe fn paste(h: HWND) -> Option<RgbaImage> {
    if OpenClipboard(h) == 0 {
        return None;
    }
    let png = RegisterClipboardFormatW(wide("PNG").as_ptr());
    let fmt = if IsClipboardFormatAvailable(png) != 0 {
        png
    } else {
        8
    };
    let mem = GetClipboardData(fmt);
    let mut v = vec![];
    if !mem.is_null() {
        let n = GlobalSize(mem);
        if n > 0 && n <= 384 << 20 {
            let p = GlobalLock(mem);
            if !p.is_null() {
                v.extend_from_slice(std::slice::from_raw_parts(p.cast::<u8>(), n));
                GlobalUnlock(mem);
            }
        }
    }
    CloseClipboard();
    if fmt == 8 {
        if v.len() < 40 {
            return None;
        }
        let head = u32::from_le_bytes(v[..4].try_into().ok()?);
        let bits = u16::from_le_bytes(v[14..16].try_into().ok()?);
        if !matches!(bits, 24 | 32) || head > 124 {
            return None;
        }
        let mut f = b"BM".to_vec();
        f.extend_from_slice(&(v.len() as u32 + 14).to_le_bytes());
        f.extend_from_slice(&[0; 4]);
        f.extend_from_slice(
            &(head + 14 + if head == 40 && v[16] == 3 { 12 } else { 0 }).to_le_bytes(),
        );
        f.extend(v);
        v = f
    }
    let r = image::ImageReader::new(std::io::Cursor::new(&v))
        .with_guessed_format()
        .ok()?;
    let (w, y) = r.into_dimensions().ok()?;
    check(w, y).ok()?;
    Some(image::load_from_memory(&v).ok()?.into_rgba8())
}
fn ratings() -> std::collections::HashMap<PathBuf, u8> {
    std::fs::read_to_string(profile("ratings"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let (n, p) = l.split_once('\t')?;
            Some((PathBuf::from(p), n.parse().ok()?))
        })
        .collect()
}
fn subfolders(path: PathBuf) -> Vec<Item> {
    let mut dirs = vec![path];
    let mut result = vec![];
    while let Some(dir) = dirs.pop() {
        if let Ok(files) = std::fs::read_dir(dir) {
            for f in files.flatten() {
                let Ok(ty) = f.file_type() else { continue };
                if ty.is_dir() {
                    use std::os::windows::fs::MetadataExt;
                    if f.metadata().is_ok_and(|m| m.file_attributes() & 0x400 == 0) {
                        dirs.push(f.path());
                    }
                } else if ty.is_file() && supported(&f.path()) {
                    result.push(Item::file(f.path()))
                }
            }
        }
    }
    result.sort_by_cached_key(|i| i.path.to_string_lossy().to_lowercase());
    result
}
struct Preview<'a> {
    s: &'a Surface,
    w: i32,
    h: i32,
}
unsafe extern "system" fn preview_proc(h: HWND, m: u32, w: usize, l: isize) -> isize {
    match m {
        WM_INITDIALOG => {
            SetWindowLongPtrW(h, GWLP_USERDATA, l);
            SetWindowTextW(h, wide("Предпросмотр печати").as_ptr());
            SetDlgItemTextW(h, 1, wide("Печать").as_ptr());
            SetDlgItemTextW(h, 2, wide("Отмена").as_ptr());
            1
        }
        WM_COMMAND if matches!(w & 65535, 1 | 2) => {
            EndDialog(h, (w & 65535) as isize);
            1
        }
        WM_PAINT => {
            let ptr = GetWindowLongPtrW(h, GWLP_USERDATA) as *const Preview;
            if ptr.is_null() {
                return 0;
            }
            let p = &*ptr;
            let mut ps = zeroed();
            let d = BeginPaint(h, &mut ps);
            let mut r = zeroed();
            GetClientRect(h, &mut r);
            let mut button = zeroed();
            GetWindowRect(GetDlgItem(h, 1), &mut button);
            let mut pt = POINT {
                x: button.left,
                y: button.top,
            };
            ScreenToClient(h, &mut pt);
            let width = r.right;
            let height = pt.y - 8;
            bar::boxfill(d, 0, 0, width, height, bgr(theme::current().panel), 0);
            let k = ((width - 30) as f64 / p.w as f64).min((height - 30) as f64 / p.h as f64);
            let (a, b) = ((p.w as f64 * k) as i32, (p.h as f64 * k) as i32);
            bar::boxfill(
                d,
                (width - a) / 2,
                (height - b) / 2,
                (width + a) / 2,
                (height + b) / 2,
                0xffffff,
                0,
            );
            let (u, v) = p.s.dims();
            let z = (a as f64 / u as f64).min(b as f64 / v as f64);
            let (x, y) = ((u as f64 * z) as i32, (v as f64 * z) as i32);
            SetStretchBltMode(d, HALFTONE);
            StretchDIBits(
                d,
                (width - x) / 2,
                (height - y) / 2,
                x,
                y,
                0,
                0,
                u,
                v,
                p.s.pixels().as_ptr().cast(),
                (&p.s.frame_info() as *const FrameInfo).cast(),
                DIB_RGB_COLORS,
                SRCCOPY,
            );
            EndPaint(h, &ps);
            1
        }
        _ => 0,
    }
}
fn keyfile() -> std::collections::HashMap<usize, usize> {
    std::fs::read_to_string(profile("keys"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let (a, b) = l.split_once(' ')?;
            let id = b.parse().ok()?;
            if !(1..=251).contains(&id) {
                return None;
            }
            Some((a.parse().ok()?, id))
        })
        .collect()
}
impl App {
    pub(super) fn bind(&mut self, id: usize) {
        let Some(k) = self.tools.capture.take() else {
            return;
        };
        if k == 0 {
            self.tools.capture = Some(0);
            return;
        }
        self.tools.keys.insert(k, id);
        self.tools.panel = 0;
        self.msg = if std::fs::write(
            profile("keys"),
            self.tools
                .keys
                .iter()
                .map(|(a, b)| format!("{a} {b}\n"))
                .collect::<String>(),
        )
        .is_ok()
        {
            "Сочетание сохранено"
        } else {
            "Ошибка записи настроек"
        }
        .into()
    }
    pub(super) unsafe fn movie_start(&mut self, item: Item, animated: bool) {
        self.launch_movie(item, animated, false)
    }
    pub(super) unsafe fn launch_movie(&mut self, item: Item, animated: bool, automatic: bool) {
        let (tx, rx) = sync_channel(1);
        let handle = self.h as usize;
        let notify = self.tx.clone();
        let gen = self.tools.generation.load(Relaxed);
        self.tools.before_movie = self.shown.as_ref().map(|s| s.pic.clone());
        self.anim = Some(rx);
        self.paused = false;
        self.due = Instant::now();
        SetTimer(self.h, 1, 10, None);
        thread::spawn(move || {
            let result = if animated {
                item.data()
            } else if automatic && !motion_candidate(&item) {
                Err("".into())
            } else {
                movie(&item)
            }
            .and_then(|data| video(data, tx));
            if let Err(e) = result {
                let _ = notify.send(Reply::VideoError(gen, e.to_string()));
                wake(handle)
            }
        });
    }
}
unsafe fn text_clip(h: HWND, s: &str) {
    let a = wide(s);
    clip(
        h,
        std::slice::from_raw_parts(a.as_ptr().cast(), a.len() * 2),
        13,
    )
}
fn sibling(i: &Item, archive_mode: bool, forward: bool) -> Option<PathBuf> {
    let cur = if archive_mode {
        i.path.as_path()
    } else {
        i.path.parent()?
    };
    let mut v = std::fs::read_dir(cur.parent()?)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            if archive_mode {
                archive(p) && p.is_file()
            } else {
                p.is_dir()
            }
        })
        .collect::<Vec<_>>();
    v.sort_by_cached_key(|p| p.to_string_lossy().to_lowercase());
    if !forward {
        v.reverse()
    }
    let idx = v.iter().position(|p| p == cur).map_or(0, |n| n + 1);
    v.iter()
        .cycle()
        .skip(idx)
        .take(v.len())
        .find(|p| {
            archive_mode
                || std::fs::read_dir(p)
                    .is_ok_and(|mut it| it.any(|e| e.is_ok_and(|f| supported(&f.path()))))
        })
        .cloned()
}
unsafe fn background(path: PathBuf, id: usize) -> windows::core::Result<()> {
    use windows::{
        core::{HSTRING, PCWSTR},
        Storage::StorageFile,
        System::UserProfile::LockScreen,
        Win32::{
            System::{Com::*, WinRT::*},
            UI::Shell::*,
        },
    };
    RoInitialize(RO_INIT_MULTITHREADED)?;
    let r = (|| {
        let file = HSTRING::from(path.as_os_str());
        if id == 142 {
            let f = StorageFile::GetFileFromPathAsync(&file)?.join()?;
            LockScreen::SetImageFileAsync(&f)?.join()
        } else {
            let wall: IDesktopWallpaper = CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL)?;
            wall.SetWallpaper(PCWSTR::null(), PCWSTR(file.as_ptr()))?;
            wall.SetPosition(match id {
                137 => DWPOS_TILE,
                138 => DWPOS_CENTER,
                139 => DWPOS_STRETCH,
                140 => DWPOS_FIT,
                _ => DWPOS_FILL,
            })
        }
    })();
    RoUninitialize();
    r
}
impl App {
    pub(super) unsafe fn task_progress(&self) {
        use windows::Win32::{System::Com::*, UI::Shell::*};
        if let Ok(task) =
            CoCreateInstance::<_, ITaskbarList3>(&TaskbarList, None, CLSCTX_INPROC_SERVER)
        {
            let hwnd = windows::Win32::Foundation::HWND(self.h);
            let _ = task.HrInit();
            if self.tools.progress && !self.list.is_empty() {
                let _ = task.SetProgressValue(hwnd, self.index as u64 + 1, self.list.len() as u64);
            } else {
                let _ = task.SetProgressState(hwnd, TBPF_NOPROGRESS);
            }
        }
    }
}

pub(super) fn thumb_root() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(|p| PathBuf::from(p).join("WVStandalone7").join("thumb-v1"))
        .unwrap_or_default()
}
static THUMB_EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static RAM: std::sync::Mutex<Cache> = std::sync::Mutex::new(Cache::empty());
fn gallery_pic(k: &Item, root: &std::path::Path, epoch: u64) -> Res<Arc<Pic>> {
    if let Some(t) = RAM.lock().unwrap_or_else(|e| e.into_inner()).get(k) {
        return Ok(t);
    }
    let stamp = k.stamp();
    let t = Arc::new(still(thumbnail_cached(k, root)?));
    let mut cache = RAM.lock().unwrap_or_else(|e| e.into_inner());
    if THUMB_EPOCH.load(Relaxed) == epoch {
        cache.put(k.clone(), stamp, t.clone())
    } else if !root.as_os_str().is_empty() {
        purge_disk()
    }
    Ok(t)
}
pub(super) fn clear_thumbs() {
    THUMB_EPOCH.fetch_add(1, Relaxed);
    RAM.lock().unwrap_or_else(|e| e.into_inner()).clear();
    remove_views(&thumb_root());
    purge_disk()
}
pub(super) fn trim_ram() {
    RAM.lock().unwrap_or_else(|e| e.into_inner()).clear()
}
fn purge_disk() {
    let root = thumb_root();
    if !root.as_os_str().is_empty() {
        for n in 0..256 {
            let _ = std::fs::remove_file(root.join(format!("{n:02x}.wv")));
        }
    }
}

impl App {
    fn edit_async(&mut self, p: Arc<Pic>, id: usize, args: String) {
        if self.editing {
            return;
        }
        self.edit_id += 1;
        let token = self.edit_id;
        self.editing = true;
        self.anim = None;
        unsafe {
            KillTimer(self.h, 1);
        }
        self.msg = "Обработка…".into();
        self.redraw = true;
        let tx = self.tx.clone();
        let h = self.h as usize;
        thread::spawn(move || {
            static EDIT: std::sync::Mutex<()> = std::sync::Mutex::new(());
            let _guard = EDIT.lock().unwrap_or_else(|e| e.into_inner());
            let r = std::panic::catch_unwind(|| {
                if id >= 160 {
                    adjust(&p.buf, id, &args)
                } else {
                    edit(&p.buf, id, &args)
                }
            })
            .map_err(|_| "Ошибка обработки".to_string())
            .and_then(|x| x.map(|v| Arc::new(still(v))).map_err(|e| e.to_string()));
            let _ = tx.send(Reply::Edited(token, p, r));
            wake(h)
        });
    }
}
