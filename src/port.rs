use super::*;
#[derive(Default)]
pub(in crate::desktop) struct Options {
    pub deep: bool,
    pub explorer: bool,
    pub bottom_off: bool,
    pub hover_nav: bool,
    pub constrain: bool,
    pub nearest: bool,
    pub click: bool,
    pub keep_zoom: bool,
    pub popup_zoom: bool,
    pub auto_movie: bool,
    pub resume: bool,
    pub rtl: bool,
    pub horizontal: bool,
    pub keep_center: bool,
    pub autosize: bool,
    pub speed: u32,
    pub opacity: u32,
    pub split: u32,
    pub interval: u32,
    pub color: u32,
    pub side: bool,
    pub mode: u8,
    pub rotation: usize,
    pub mouse: (i32, i32),
    pub base: Option<Arc<Pic>>,
    pub side_gen: u64,
    pub writing: bool,
    pub scroll_zoom: bool,
    pub keep_bounds: bool,
}
fn val(s: &str, name: &str, d: u32) -> u32 {
    s.lines()
        .filter_map(|l| l.split_once('='))
        .find(|(k, _)| *k == name)
        .and_then(|(_, n)| n.parse().ok())
        .unwrap_or(d)
}
impl Tools {
    pub(in crate::desktop) fn restore(&mut self) {
        let s = std::fs::read_to_string(profile("settings")).unwrap_or_default();
        let p = &mut self.opt;
        macro_rules! flag{($($f:ident),*)=>{$(p.$f=val(&s,stringify!($f),0)!=0;)*}}
        flag!(
            explorer,
            bottom_off,
            hover_nav,
            constrain,
            nearest,
            click,
            keep_zoom,
            popup_zoom,
            auto_movie,
            resume,
            rtl,
            horizontal,
            keep_center,
            autosize,
            scroll_zoom,
            keep_bounds
        );
        p.speed = val(&s, "speed", 20).clamp(1, 100);
        p.opacity = val(&s, "opacity", 50).min(100);
        p.split = val(&s, "split", 50).min(100);
        p.interval = val(&s, "interval", 480).clamp(80, 5000);
        p.color = val(&s, "color", 0x191411) & 0xffffff;
        macro_rules! mode{($($f:ident),*)=>{$(self.$f=val(&s,stringify!($f),0)!=0;)*}}
        mode!(no_loop, fullpath, scroll, strip, sync, progress);
    }
    pub(in crate::desktop) fn persist(&self) {
        let mut s = String::new();
        let p = &self.opt;
        macro_rules! save{($obj:ident,$($f:ident),*)=>{$(s.push_str(&format!("{}={}\n",stringify!($f),$obj.$f as u32));)*}}
        save!(
            p,
            explorer,
            bottom_off,
            hover_nav,
            constrain,
            nearest,
            click,
            keep_zoom,
            popup_zoom,
            auto_movie,
            resume,
            rtl,
            horizontal,
            keep_center,
            autosize,
            scroll_zoom,
            keep_bounds,
            speed,
            opacity,
            split,
            interval,
            color
        );
        save!(self, no_loop, fullpath, scroll, strip, sync, progress);
        let _ = std::fs::write(profile("settings"), s);
    }
}
impl App {
    pub(in crate::desktop) fn bar_visible(&self) -> bool {
        self.full.is_none()
            && !self.tools.hidden
            && (!self.tools.opt.bottom_off
                || self.tools.panel != 0
                || self.tools.opt.mouse.1 >= self.size().1 - self.unit(88))
    }
    pub(in crate::desktop) fn adjacent(&mut self) {
        if !self.tools.opt.side || self.list.len() < 2 {
            return;
        }
        self.tools.opt.side_gen += 1;
        let generation = self.tools.opt.side_gen;
        let k = self.list[(self.index + 1) % self.list.len()].clone();
        let tx = self.tx.clone();
        let h = self.h as usize;
        if let Some(p) = self.cache.get(&k).filter(|p| p.source.is_none()) {
            self.pin = Some(Surface::new(p, self.light));
            return;
        }
        self.pin = None;
        thread::spawn(move || {
            if let Ok(Ok(p)) = std::panic::catch_unwind(|| read(&k)) {
                let _ = tx.send(Reply::Adjacent(generation, k, Arc::new(p)));
                wake(h)
            }
        });
    }
    pub(in crate::desktop) fn remember_bounds(&self) {
        if self.full.is_some() || !self.tools.opt.keep_bounds {
            return;
        }
        unsafe {
            let mut r = zeroed();
            if IsIconic(self.h) == 0 && IsZoomed(self.h) == 0 && GetWindowRect(self.h, &mut r) != 0
            {
                let _ = std::fs::write(
                    profile("bounds"),
                    format!("{} {} {} {}", r.left, r.top, r.right, r.bottom),
                );
            }
        }
    }
    pub(in crate::desktop) unsafe fn startup(&mut self) -> Option<PathBuf> {
        if self.tools.opt.keep_bounds {
            let v: Vec<i32> = std::fs::read_to_string(profile("bounds"))
                .unwrap_or_default()
                .split_whitespace()
                .filter_map(|s| s.parse().ok())
                .collect();
            if let &[left, top, right, bottom] = v.as_slice() {
                let r = RECT {
                    left,
                    top,
                    right,
                    bottom,
                };
                let (w, h) = (right.saturating_sub(left), bottom.saturating_sub(top));
                if (240..=32768).contains(&w)
                    && (180..=32768).contains(&h)
                    && !MonitorFromRect(&r, MONITOR_DEFAULTTONULL).is_null()
                {
                    SetWindowPos(self.h, null_mut(), left, top, w, h, SWP_NOZORDER);
                }
            }
        }
        if self.tools.opt.resume {
            paths("startup")
                .into_iter()
                .find(|p| p.exists())
                .or_else(|| paths("last").into_iter().find(|p| p.exists()))
        } else {
            None
        }
    }
    pub(in crate::desktop) unsafe fn write_frame(&mut self, id: usize) {
        let Some(k) = self.item().cloned() else {
            return self.command(2);
        };
        let Some(s) = &self.shown else { return };
        if self.tools.opt.writing {
            return;
        }
        if k.entry.is_some()
            || !matches!(
                ext(&k.path).as_str(),
                "jpg" | "jpeg" | "png" | "bmp" | "webp"
            )
            || s.pic.anim
        {
            if id == 193 {
                popup(self.h, "Оптимизация доступна для отдельных статичных PNG.")
            } else {
                self.command(2)
            }
            return;
        }
        if id == 193 && ext(&k.path) != "png" {
            popup(self.h, "Оптимизация без потерь доступна для PNG.");
            return;
        }
        let question = if id == 193 {
            "Сжать исходный PNG без изменения пикселей? Правки на экране не применяются."
        } else {
            "Заменить исходный файл текущим кадром? Метаданные в новой версии будут удалены."
        };
        if MessageBoxW(
            self.h,
            wide(format!(
                "{question}\n{}\nРядом останется копия .bak.",
                k.path.display()
            ))
            .as_ptr(),
            wide("Wanned View").as_ptr(),
            MB_YESNO | MB_DEFBUTTON2,
        ) != IDYES
        {
            return;
        }
        let tx = self.tx.clone();
        let h = self.h as usize;
        let p = s.pic.clone();
        self.tools.opt.writing = true;
        self.msg = "Сохранение…".into();
        thread::spawn(move || {
            let r = (|| -> Res<String> {
                let orig = k.data()?;
                let data = if id == 193 {
                    minimize_png(&orig)?
                } else {
                    let data = encode(&k.path, &p.buf)?;
                    let decoded = image::load_from_memory(&data)?;
                    if (decoded.width(), decoded.height()) != p.buf.dimensions() {
                        return Err("Проверка размера не пройдена".into());
                    }
                    data
                };
                let path = commit(&k.path, &orig, &data)?;
                Ok(format!(
                    "{} → {} байт\nКопия исходника\n{}",
                    orig.len(),
                    data.len(),
                    path.display()
                ))
            })();
            let _ = tx.send(Reply::Written(k, r.map_err(|e| e.to_string())));
            wake(h)
        });
    }
    pub(in crate::desktop) unsafe fn more(&mut self, id: usize) {
        let h = self.h;
        match id {
            191 => {
                self.tools.opt.explorer = !self.tools.opt.explorer;
                self.tools.descending = false;
                if let Some(k) = self.item().cloned() {
                    if k.entry.is_none() {
                        let on = self.tools.opt.explorer;
                        let tx = self.tx.clone();
                        let handle = h as usize;
                        self.serial += 1;
                        let n = self.serial;
                        thread::spawn(move || {
                            let mut sorted = false;
                            let r = list(&k.path)
                                .map(|mut v| {
                                    if on {
                                        sorted = explorer::sort(&mut v)
                                    }
                                    v
                                })
                                .map_err(|e| e.to_string());
                            let _ = tx.send(Reply::List(n, r));
                            if on && !sorted {
                                let _ = tx.send(Reply::Status(
                                    n,
                                    "Папка не найдена в Проводнике. Применён естественный порядок."
                                        .into(),
                                ));
                            }
                            wake(handle)
                        });
                    }
                }
            }
            192 | 193 => self.write_frame(id),
            194 => {
                if let Some(s) = &self.shown {
                    if let Some(p) = save_dialog(h, true, true) {
                        if ext(&p) != "pdf" {
                            popup(h, "Укажите расширение .pdf");
                            return;
                        }
                        let t = self.tx.clone();
                        let h = h as usize;
                        let pic = s.pic.clone();
                        thread::spawn(move || {
                            let _ = t
                                .send(Reply::Saved(export(p, &pic.buf).map_err(|e| e.to_string())));
                            wake(h);
                        });
                    }
                }
            }
            195 => self.tools.opt.bottom_off = !self.tools.opt.bottom_off,
            196 => self.tools.opt.hover_nav = !self.tools.opt.hover_nav,
            197 => self.tools.opt.constrain = !self.tools.opt.constrain,
            198 => {
                self.tools.opt.side = !self.tools.opt.side;
                self.tools.opt.side_gen += 1;
                self.pin = None;
                if self.tools.blink {
                    self.tool(117)
                }
                self.adjacent()
            }
            199 | 200 => {
                if self.pin.is_none() {
                    self.command(18);
                    return;
                }
                if let Some(p) = self.tools.opt.base.take() {
                    self.replace_view(p)
                }
                if self.tools.blink {
                    self.tool(117)
                }
                let m = (self.tools.opt.mode + if id == 200 { 1 } else { 5 }) % 6;
                self.tools.sync = m == 5;
                if (1..=3).contains(&m) {
                    self.tool(70 + m as usize)
                } else if m == 4 {
                    self.tool(117)
                }
                self.tools.opt.mode = m;
                self.msg = [
                    "Рядом",
                    "Наложение",
                    "Разница",
                    "Разделение",
                    "Мигание",
                    "Общий масштаб",
                ][m as usize]
                    .into()
            }
            201..=205 => {
                let n = if id == 205 { 0 } else { id - 201 };
                let delta = (n + 4 - self.tools.opt.rotation) % 4;
                if delta > 0 {
                    self.tool([0, 21, 70, 22][delta])
                }
                self.tools.opt.rotation = n;
                if id == 205 {
                    self.command(12)
                }
            }
            206..=209 => {
                let k = ["settings", "keys", "history", "favorites"][id - 206];
                let p = profile(k);
                if !p.exists() {
                    if k == "settings" {
                        self.tools.persist()
                    } else {
                        let _ = std::fs::File::create_new(&p);
                    }
                }
                let _ = std::process::Command::new("notepad.exe").arg(p).spawn();
            }
            210 => self.tool(142),
            211 => {
                self.tools.opt.rtl = !self.tools.opt.rtl;
            }
            212 => {
                let p = &mut self.tools.opt;
                if let Some(a) = ask(
                    h,
                    "Наложение %, граница %, мигание мс",
                    &format!("{} {} {}", p.opacity, p.split, p.interval),
                ) {
                    let v: Vec<u32> = a
                        .split_whitespace()
                        .filter_map(|s| s.parse().ok())
                        .collect();
                    if let &[o, s, i] = v.as_slice() {
                        p.opacity = o.min(100);
                        p.split = s.min(100);
                        p.interval = i.clamp(80, 5000);
                        if self.tools.blink {
                            SetTimer(h, 3, p.interval, None);
                        }
                    }
                }
            }
            213 => self.tools.opt.horizontal = !self.tools.opt.horizontal,
            214 => self.tools.opt.nearest = !self.tools.opt.nearest,
            215 => {
                let c = self.tools.opt.color;
                if let Some(s) = ask(h, "Фон • цвет RGB", &format!("{:06X}", c.swap_bytes() >> 8))
                {
                    if let Ok(v) = u32::from_str_radix(s.trim_start_matches('#'), 16) {
                        self.tools.opt.color = v.swap_bytes() >> 8
                    }
                }
            }
            216 => {
                if let Some(s) = ask(
                    h,
                    "Шаг масштаба в процентах",
                    &self.tools.opt.speed.to_string(),
                ) {
                    if let Ok(v) = s.parse::<u32>() {
                        self.tools.opt.speed = v.clamp(1, 100)
                    }
                }
            }
            217 => self.tools.opt.click = !self.tools.opt.click,
            218 => self.tools.opt.keep_zoom = !self.tools.opt.keep_zoom,
            219 => self.tools.opt.popup_zoom = !self.tools.opt.popup_zoom,
            220 => self.tools.opt.auto_movie = !self.tools.opt.auto_movie,
            221 => {
                self.tools.opt.resume = !self.tools.opt.resume;
                if !self.tools.opt.resume {
                    let _ = std::fs::remove_file(profile("last"));
                    let _ = std::fs::remove_file(profile("startup"));
                }
            }
            222 => {
                if let Some(p) = dialog(h, false) {
                    self.tools.opt.resume = true;
                    let _ = std::fs::write(profile("startup"), p.to_string_lossy().as_bytes());
                }
            }
            223 => self.tools.opt.keep_center = !self.tools.opt.keep_center,
            224 => self.tools.opt.autosize = !self.tools.opt.autosize,
            225 => self.tools.opt.keep_bounds = !self.tools.opt.keep_bounds,
            226 => self.tools.opt.scroll_zoom = !self.tools.opt.scroll_zoom,
            227 => {
                if let Some(p) = &self.shown {
                    let (w, y) = p.dims();
                    let (_, a, b) = self.area();
                    self.zoom = (a as f64 / w as f64).min(b as f64 / y as f64);
                    self.pan = (0, 0)
                }
            }
            228 => {
                self.tools.opt.mouse = (-1, -1);
                self.msg = "Щёлкните по изображению, чтобы скопировать цвет".into();
                self.tools.picker = true
            }
            229 => {
                if let Some(p) = &self.shown {
                    let k = self.scale();
                    let (_, a, b) = self.area();
                    let (u, v) = p.dims();
                    let x = ((a as f64 - u as f64 * k) / 2. + self.pan.0 as f64).round() as i32;
                    let y = ((b as f64 - v as f64 * k) / 2. + self.pan.1 as f64).round() as i32;
                    let i = (-x as f64 / k).max(0.) as u32;
                    let j = (-y as f64 / k).max(0.) as u32;
                    let w = (((a - x) as f64 / k).ceil() as u32)
                        .min(u as u32)
                        .saturating_sub(i);
                    let z = (((b - y) as f64 / k).ceil() as u32)
                        .min(v as u32)
                        .saturating_sub(j);
                    if w > 0 && z > 0 {
                        let buf = imageops::crop_imm(&p.pic.buf, i, j, w, z).to_image();
                        self.history_push();
                        self.replace_view(Arc::new(still(buf)))
                    }
                }
            }
            238 => {
                self.palette.open();
            }
            239 => self.command(2),
            240 => self.step(10),
            241 => self.step(-10),
            242 => self.step(100),
            243 => self.step(-100),
            244 => self.select(0),
            245 => self.select(self.list.len().saturating_sub(1)),
            246 => self.pan.1 += self.unit(90),
            247 => self.pan.1 -= self.unit(90),
            248 => {
                self.tools.opt.autosize = false;
                self.tools.opt.scroll_zoom = false;
                if self.full.is_some() {
                    self.command(16)
                }
                ShowWindow(h, SW_RESTORE);
                self.tools.persist()
            }
            230..=237 => self.tools.panel = if self.tools.panel == id { 0 } else { id },
            _ => {}
        }
    }
}
