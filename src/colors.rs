//! Independent settings window, so the player can keep presenting during edits.
use super::*;
use crate::theme::{self, bgr, mix, readable, Rgb, Theme, PRESETS};
use resvg::tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Transform};
use windows_sys::Win32::UI::Controls::WM_MOUSELEAVE;

const W: i32 = 664;
const H: i32 = 586;
const ACTIVATE: u32 = WM_APP + 17;
const RESET: usize = 20;
const CANCEL: usize = 21;
const SAVE: usize = 22;
const BG: Rgb = [18, 21, 28];
const FG: Rgb = [241, 244, 250];
const SUB: Rgb = [162, 174, 194];
const LINE: Rgb = [53, 61, 75];
const ENTRY: Rgb = [30, 35, 45];
const LABELS: [(&str, &str); 7] = [
    ("Главная кнопка", "Primary button"),
    ("Фон панели", "Panel"),
    ("Другие кнопки", "Other buttons"),
    ("Текст и значки", "Text and icons"),
    ("Шкала", "Track"),
    ("Заполнение шкалы", "Progress"),
    ("При наведении", "Hover"),
];

#[derive(Clone, Copy)]
struct Ui {
    theme: Theme,
    en: bool,
    hot: Option<usize>,
    focus: Option<usize>,
    pressed: Option<usize>,
}
thread_local! {
    static UI: Cell<Ui> = Cell::new(Ui{theme:theme::load(),en:theme::english(),hot:None,focus:None,pressed:None});
}
use std::cell::Cell;
impl Ui {
    fn tr<'a>(self, ru: &'a str, en: &'a str) -> &'a str {
        if self.en {
            en
        } else {
            ru
        }
    }
    fn hot(self, i: usize) -> bool {
        self.hot == Some(i) || self.focus == Some(i)
    }
}
type Box4 = (i32, i32, i32, i32);
fn row(i: usize) -> Box4 {
    (
        24 + 314 * (i as i32 % 2),
        310 + (i as i32 / 2) * 50,
        302,
        43,
    )
}
fn area(i: usize) -> Box4 {
    match i {
        0..=5 => (24 + 104 * i as i32, 182, 96, 70),
        6..=19 => {
            let (x, y, _, h) = row((i - 6) / 2);
            if i % 2 == 0 {
                (x, y, 207, h)
            } else {
                (x + 207, y, 95, h)
            }
        }
        RESET => (24, 531, 168, 37),
        CANCEL => (391, 531, 110, 37),
        _ => (511, 531, 129, 37),
    }
}
unsafe fn scale(h: HWND) -> f32 {
    let mut r = RECT::default();
    GetClientRect(h, &mut r);
    (r.right as f32 / W as f32)
        .min(r.bottom as f32 / H as f32)
        .max(0.1)
}
unsafe fn hit(h: HWND, l: isize) -> Option<usize> {
    let (x, y) = point(l);
    let k = scale(h);
    let (x, y) = ((x as f32 / k) as i32, (y as f32 / k) as i32);
    (0..=SAVE).find(|&i| {
        let (a, b, w, d) = area(i);
        x >= a && x < a + w && y >= b && y < b + d
    })
}

// Draw the curves into a BGRA-compatible DIB. Text is rasterized by Windows
// at the destination DPI, before a single blit to the settings window.
struct Surface {
    canvas: Pixmap,
    k: f32,
    labels: Vec<(String, Box4, i32, i32, Rgb, u32)>,
}
fn ink([r, g, b]: Rgb) -> Color {
    Color::from_rgba8(b, g, r, 255)
}
impl Surface {
    fn shape(&mut self, p: PathBuilder, c: Rgb) {
        let Some(path) = p.finish() else { return };
        let mut paint = Paint::default();
        paint.set_color(ink(c));
        self.canvas.fill_path(
            &path,
            &paint,
            FillRule::Winding,
            Transform::from_scale(self.k, self.k),
            None,
        );
    }
    fn block(&mut self, (x, y, w, h): Box4, r: i32, c: Rgb) {
        let (x, y, a, b) = (x as f32, y as f32, (x + w) as f32, (y + h) as f32);
        let r = r.min(w / 2).min(h / 2) as f32;
        let t = r * 0.447715;
        let mut p = PathBuilder::new();
        p.move_to(x + r, y);
        p.line_to(a - r, y);
        p.cubic_to(a - t, y, a, y + t, a, y + r);
        p.line_to(a, b - r);
        p.cubic_to(a, b - t, a - t, b, a - r, b);
        p.line_to(x + r, b);
        p.cubic_to(x + t, b, x, b - t, x, b - r);
        p.line_to(x, y + r);
        p.cubic_to(x, y + t, x + t, y, x + r, y);
        p.close();
        self.shape(p, c);
    }
    fn label(&mut self, s: &str, r: Box4, size: i32, weight: i32, color: Rgb, align: u32) {
        self.labels.push((s.into(), r, size, weight, color, align))
    }
    fn preview(&mut self, t: Theme) {
        let text = readable(t.text, t.panel);
        self.block((24, 65, 616, 72), 16, mix(t.panel, t.text, 16));
        self.block((25, 66, 614, 70), 15, t.panel);
        self.block((43, 81, 40, 40), 20, t.accent);
        let mut p = PathBuilder::new();
        p.move_to(59., 92.);
        p.line_to(72., 101.);
        p.line_to(59., 110.);
        p.close();
        self.shape(p, t.on_accent());
        self.label("01:24", (90, 81, 58, 40), 15, 600, text, DT_CENTER);
        self.block((156, 98, 223, 6), 3, t.rail);
        self.block((156, 98, 98, 6), 3, t.progress);
        self.block((247, 94, 14, 14), 7, text);
        self.label("03:12", (388, 81, 58, 40), 15, 400, t.muted(), DT_CENTER);
        self.block((450, 82, 38, 38), 11, t.button);
        self.label(
            "\u{e767}",
            (450, 82, 38, 38),
            18,
            0,
            readable(t.text, t.button),
            DT_CENTER,
        );
        self.block((491, 98, 71, 6), 3, t.rail);
        self.block((491, 98, 53, 6), 3, t.progress);
        self.block((538, 95, 12, 12), 6, text);
        self.block((582, 82, 38, 38), 11, t.button);
        self.label(
            "\u{e740}",
            (582, 82, 38, 38),
            15,
            0,
            readable(t.text, t.button),
            DT_CENTER,
        );
    }
    fn draw(&mut self, s: Ui) {
        self.canvas.fill(ink(BG));
        let accent = readable(s.theme.accent, BG);
        self.label(
            s.tr("Цвета интерфейса", "Interface colors"),
            (24, 14, 394, 40),
            24,
            650,
            FG,
            DT_LEFT,
        );
        self.label(
            s.tr("Просмотрщик и плеер", "Viewer and player"),
            (417, 19, 223, 34),
            14,
            400,
            SUB,
            DT_RIGHT,
        );
        self.preview(s.theme);
        self.label(
            s.tr("Готовые темы", "Themes"),
            (24, 148, 616, 26),
            16,
            600,
            FG,
            DT_LEFT,
        );
        for (i, (ru, en, t)) in PRESETS.into_iter().enumerate() {
            let (x, y, w, h) = area(i);
            let active = s.theme == t;
            let border = if s.hot(i) {
                FG
            } else if active {
                t.accent
            } else {
                LINE
            };
            self.block(area(i), 12, border);
            let a = if active || s.hot(i) { 2 } else { 1 };
            self.block((x + a, y + a, w - 2 * a, h - 2 * a), 12 - a, t.panel);
            self.block((x + 14, y + 14, 18, 18), 9, t.accent);
            self.block((x + 39, y + 17, 42, 4), 2, t.rail);
            self.block((x + 39, y + 25, 28, 4), 2, t.progress);
            self.label(
                s.tr(ru, en),
                (x, y + 35, w, 27),
                14,
                if active { 650 } else { 450 },
                t.text,
                DT_CENTER,
            );
        }
        self.label(
            s.tr("Свои цвета", "Custom colors"),
            (24, 267, 210, 30),
            16,
            600,
            FG,
            DT_LEFT,
        );
        self.label(
            s.tr(
                "Нажмите на образец или на HEX-код",
                "Click a swatch or its hex code",
            ),
            (228, 267, 412, 30),
            14,
            400,
            SUB,
            DT_RIGHT,
        );
        for (i, c) in s.theme.colors().into_iter().enumerate() {
            let id = 6 + i * 2;
            let (x, y, w, h) = row(i);
            let bg = if s.hot(id) { [43, 51, 65] } else { ENTRY };
            self.block(row(i), 10, bg);
            self.block((x + 11, y + 9, 25, 25), 7, mix(c, FG, 27));
            self.block((x + 12, y + 10, 23, 23), 6, c);
            self.label(
                s.tr(LABELS[i].0, LABELS[i].1),
                (x + 47, y, 159, h),
                14,
                500,
                FG,
                DT_LEFT,
            );
            let hex_bg = if s.hot(id + 1) {
                [58, 68, 86]
            } else {
                [21, 25, 33]
            };
            self.block((x + w - 94, y + 6, 88, 31), 7, hex_bg);
            self.label(
                &theme::hex(c),
                (x + w - 94, y + 6, 88, 31),
                14,
                550,
                if s.hot(id + 1) { FG } else { [191, 202, 221] },
                DT_CENTER,
            );
        }
        let (_, y, _, h) = row(7);
        self.label(
            s.tr("Изменения видны сразу", "Live preview"),
            (338, y, 302, h),
            14,
            400,
            SUB,
            DT_CENTER,
        );
        self.block((24, 517, 616, 1), 0, LINE);
        for (id, ru, en) in [
            (RESET, "По умолчанию", "Use defaults"),
            (CANCEL, "Отмена", "Cancel"),
            (SAVE, "Сохранить", "Save"),
        ] {
            let r = area(id);
            let bg = match id {
                SAVE if s.hot(id) => mix(accent, FG, 17),
                SAVE => accent,
                _ if s.hot(id) => [49, 57, 72],
                CANCEL => ENTRY,
                _ => BG,
            };
            self.block(
                r,
                10,
                if s.pressed == Some(id) {
                    mix(bg, FG, 15)
                } else {
                    bg
                },
            );
            self.label(
                s.tr(ru, en),
                r,
                15,
                600,
                if id == SAVE {
                    theme::contrast_ink(bg)
                } else if id == RESET {
                    accent
                } else {
                    FG
                },
                DT_CENTER,
            );
        }
    }
    unsafe fn present(&self, dc: HDC, w: i32, h: i32) {
        let d = CreateCompatibleDC(dc);
        let bm = CreateCompatibleBitmap(dc, w, h);
        let prev = SelectObject(d, bm);
        let mut info: BITMAPINFO = zeroed();
        info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as _;
        info.bmiHeader.biWidth = w;
        info.bmiHeader.biHeight = -h;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        StretchDIBits(
            d,
            0,
            0,
            w,
            h,
            0,
            0,
            w,
            h,
            self.canvas.data().as_ptr().cast(),
            &info,
            DIB_RGB_COLORS,
            SRCCOPY,
        );
        SetBkMode(d, TRANSPARENT as i32);
        let u = |x: i32| (x as f32 * self.k).round() as i32;
        for (s, (x, y, w, h), px, weight, c, alignment) in &self.labels {
            let mut r = RECT {
                left: u(*x),
                top: u(*y),
                right: u(x + w),
                bottom: u(y + h),
            };
            let face = if *weight == 0 {
                "Segoe MDL2 Assets"
            } else if s.starts_with('#') {
                "Consolas"
            } else {
                "Segoe UI"
            };
            let f = CreateFontW(
                -u(*px),
                0,
                0,
                0,
                if *weight == 0 { 400 } else { *weight },
                0,
                0,
                0,
                1,
                0,
                0,
                5,
                0,
                wide(face).as_ptr(),
            );
            let old = SelectObject(d, f);
            SetTextColor(d, bgr(*c));
            DrawTextW(
                d,
                wide(s).as_ptr(),
                -1,
                &mut r,
                alignment | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            SelectObject(d, old);
            DeleteObject(f);
        }
        BitBlt(dc, 0, 0, w, h, d, 0, 0, SRCCOPY);
        SelectObject(d, prev);
        DeleteObject(bm);
        DeleteDC(d);
    }
}
unsafe fn paint(h: HWND) {
    let mut ps = zeroed();
    let dc = BeginPaint(h, &mut ps);
    let mut r = RECT::default();
    GetClientRect(h, &mut r);
    if let Some(canvas) = Pixmap::new(r.right as u32, r.bottom as u32) {
        let mut s = Surface {
            canvas,
            k: scale(h),
            labels: Vec::new(),
        };
        s.draw(UI.get());
        s.present(dc, r.right, r.bottom);
    }
    EndPaint(h, &ps);
}
unsafe fn activate(h: HWND, id: usize) {
    let s = UI.get();
    let mut t = s.theme;
    match id {
        RESET => t = Theme::default(),
        SAVE => {
            if let Err(e) = theme::save(t) {
                popup(
                    h,
                    &format!(
                        "{} {e}",
                        s.tr("Не удалось сохранить тему.", "Could not save theme.")
                    ),
                );
                return;
            }
            DestroyWindow(h);
            return;
        }
        CANCEL => {
            DestroyWindow(h);
            return;
        }
        0..=5 => t = PRESETS[id].2,
        6..=19 => {
            let i = (id - 6) / 2;
            let c = t.colors()[i];
            let next = if id % 2 == 0 {
                let mut custom = [0u32; 16];
                for (j, slot) in custom.iter_mut().enumerate() {
                    *slot = bgr(if j < 7 {
                        t.colors()[j]
                    } else if j < 13 {
                        PRESETS[j - 7].2.accent
                    } else {
                        [[255; 3], [128; 3], [0; 3]][j - 13]
                    });
                }
                let mut pick: CHOOSECOLORW = zeroed();
                pick.lStructSize = size_of::<CHOOSECOLORW>() as u32;
                pick.hwndOwner = h;
                pick.rgbResult = bgr(c);
                pick.lpCustColors = custom.as_mut_ptr();
                pick.Flags = CC_FULLOPEN | CC_RGBINIT;
                if ChooseColorW(&mut pick) == 0 {
                    return;
                }
                let [r, g, b, _] = pick.rgbResult.to_le_bytes();
                [r, g, b]
            } else {
                let (ru, en) = LABELS[i];
                let title = format!("{}   ·   #RRGGBB", s.tr(ru, en));
                let mut code = theme::hex(c);
                loop {
                    let Some(value) = actions::ask(h, &title, &code) else {
                        return;
                    };
                    if let Some(c) = theme::parse_hex(&value) {
                        break c;
                    }
                    popup(
                        h,
                        s.tr(
                            "Введите шесть цифр HEX, например #439AFF.",
                            "Enter six hex digits, for example #439AFF.",
                        ),
                    );
                    code = value;
                }
            };
            t.set(i, next);
        }
        _ => return,
    }
    UI.set(Ui {
        theme: t,
        ..UI.get()
    });
    theme::preview(t);
    InvalidateRect(h, null(), 0);
}

unsafe fn resize(h: HWND, center: POINT, dpi: u32) {
    let mut mon: MONITORINFO = zeroed();
    mon.cbSize = size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(MonitorFromPoint(center, MONITOR_DEFAULTTONEAREST), &mut mon) == 0 {
        return;
    }
    let work = mon.rcWork;
    let (mw, mh) = (work.right - work.left, work.bottom - work.top);
    let mut frame = RECT::default();
    AdjustWindowRectExForDpi(&mut frame, STYLE, 0, 0, dpi);
    let (fw, fh) = (frame.right - frame.left, frame.bottom - frame.top);
    let k = (dpi as f32 / 96.)
        .min((mw - fw - 12) as f32 / W as f32)
        .min((mh - fh - 12) as f32 / H as f32)
        .max(0.4);
    let (w, d) = (
        (W as f32 * k).round() as i32 + fw,
        (H as f32 * k).round() as i32 + fh,
    );
    let (left, top) = (work.left + (mw - w) / 2, work.top + (mh - d) / 2);
    SetWindowPos(
        h,
        null_mut(),
        left,
        top,
        w,
        d,
        SWP_NOACTIVATE | SWP_NOZORDER,
    );
}
const STYLE: u32 = WS_SYSMENU | WS_CAPTION | WS_MINIMIZEBOX;
unsafe extern "system" fn procedure(h: HWND, msg: u32, w: usize, l: isize) -> isize {
    let mut s = UI.get();
    match msg {
        WM_PAINT => {
            paint(h);
            return 0;
        }
        WM_ERASEBKGND => return 1,
        WM_DPICHANGED if l != 0 => {
            let r = *(l as *const RECT);
            resize(
                h,
                POINT {
                    x: (r.left + r.right) / 2,
                    y: (r.top + r.bottom) / 2,
                },
                (w & 65535) as u32,
            );
            return 0;
        }
        WM_MOUSEMOVE => {
            let hot = hit(h, l);
            if hot == s.hot {
                return 0;
            }
            s.hot = hot;
            s.focus = None;
            let mut tracking = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as _,
                dwFlags: TME_LEAVE,
                hwndTrack: h,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut tracking);
        }
        WM_MOUSELEAVE => s.hot = None,
        WM_SETCURSOR if l as u16 == HTCLIENT as u16 => {
            let mut p = POINT::default();
            GetCursorPos(&mut p);
            ScreenToClient(h, &mut p);
            let pos = ((p.y as u16 as usize) << 16) | p.x as u16 as usize;
            let cursor = if hit(h, pos as isize).is_some() {
                IDC_HAND
            } else {
                IDC_ARROW
            };
            SetCursor(LoadCursorW(null_mut(), cursor));
            return 1;
        }
        WM_LBUTTONDOWN => {
            s.pressed = hit(h, l);
            s.focus = None;
            if s.pressed.is_some() {
                SetCapture(h);
            }
        }
        WM_LBUTTONUP => {
            let was = s.pressed.take();
            ReleaseCapture();
            if let Some(i) = was.filter(|&i| Some(i) == hit(h, l)) {
                PostMessageW(h, ACTIVATE, i, 0);
            }
        }
        WM_CAPTURECHANGED => s.pressed = None,
        WM_KEYDOWN => {
            let next = match w {
                27 => Some(CANCEL),
                13 => Some(s.focus.unwrap_or(SAVE)),
                32 => s.focus,
                9 | 37..=40 => {
                    let back = w == 37 || w == 38 || (w == 9 && GetKeyState(16) < 0);
                    let n = SAVE + 1;
                    s.focus = Some(if back {
                        (s.focus.unwrap_or(0) + n - 1) % n
                    } else {
                        (s.focus.unwrap_or(n - 1) + 1) % n
                    });
                    s.hot = None;
                    None
                }
                _ => return DefWindowProcW(h, msg, w, l),
            };
            if let Some(i) = next {
                PostMessageW(h, ACTIVATE, i, 0);
            }
        }
        WM_DESTROY => {
            // A saved theme is now the profile value. Closing any other way
            // restores the previous palette in every previewing window.
            theme::preview(theme::load());
            PostQuitMessage(0);
            return 0;
        }
        _ => return DefWindowProcW(h, msg, w, l),
    }
    UI.set(s);
    InvalidateRect(h, null(), 0);
    0
}
pub fn run() {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let class = wide("WannedView.InterfaceColors.8");
        let current = FindWindowW(class.as_ptr(), null());
        if !current.is_null() {
            if IsIconic(current) != 0 {
                ShowWindow(current, SW_RESTORE);
            }
            SetForegroundWindow(current);
            return;
        }
        let inst = GetModuleHandleW(null());
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            hInstance: inst,
            lpfnWndProc: Some(procedure),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hIcon: icon(),
            lpszClassName: class.as_ptr(),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let mut p = POINT::default();
        GetCursorPos(&mut p);
        let title = UI.get().tr(
            "Wanned View   ·   Оформление",
            "Wanned View   ·   Appearance",
        );
        let h = CreateWindowExW(
            0,
            class.as_ptr(),
            wide(title).as_ptr(),
            STYLE,
            p.x,
            p.y,
            1,
            1,
            null_mut(),
            null_mut(),
            inst,
            null(),
        );
        if h.is_null() {
            popup(
                h,
                UI.get().tr(
                    "Не удалось открыть настройки цвета.",
                    "Unable to open color settings.",
                ),
            );
            return;
        }
        resize(h, p, GetDpiForWindow(h));
        for (a, v) in [
            (DWMWA_USE_IMMERSIVE_DARK_MODE, 1u32),
            (DWMWA_CAPTION_COLOR, bgr(BG)),
        ] {
            DwmSetWindowAttribute(h, a as u32, (&v as *const u32).cast(), 4);
        }
        ShowWindow(h, SW_SHOW);
        SetForegroundWindow(h);
        let mut msg = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if msg.hwnd == h && msg.message == ACTIVATE {
                activate(h, msg.wParam);
            } else {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}
