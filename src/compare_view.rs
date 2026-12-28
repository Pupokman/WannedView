//! Comparison previews never replace the image used for edits, clipboard or export.
use super::*;
use std::sync::Weak;

pub(super) struct Preview {
    before: Weak<Pic>,
    after: Weak<Pic>,
    mode: Mode,
}
enum Mode {
    Wipe { fraction: f64, grab: Option<i32> },
    Waiting(Arc<()>),
    Difference(Report),
}
pub(super) struct Report {
    image: Surface,
    changed: usize,
    peak: u8,
}

impl Preview {
    fn matches(&self, before: Option<&Surface>, after: Option<&Surface>) -> bool {
        before.is_some_and(|s| Arc::as_ptr(&s.pic) == self.before.as_ptr())
            && after.is_some_and(|s| Arc::as_ptr(&s.pic) == self.after.as_ptr())
    }
}

// Compare original RGBA, before checkerboard compositing. Alpha differences
// lift all channels, so an opacity change is visible even on a black image.
fn difference(a: &RgbaImage, b: &RgbaImage, ticket: &Weak<()>) -> Option<Report> {
    if a.dimensions() != b.dimensions() || ticket.strong_count() == 0 {
        return None;
    }
    let mut result = Vec::new();
    result.try_reserve_exact(a.len()).ok()?;
    let mut changed = 0;
    let mut peak = 0;
    for (left, right) in a.chunks(256 * 1024).zip(b.chunks(256 * 1024)) {
        if ticket.strong_count() == 0 {
            return None;
        }
        for (p, q) in left.chunks_exact(4).zip(right.chunks_exact(4)) {
            let alpha = p[3].abs_diff(q[3]);
            let delta = [0, 1, 2].map(|i| p[i].abs_diff(q[i]).max(alpha));
            let value = delta[0].max(delta[1]).max(delta[2]);
            changed += usize::from(value != 0);
            peak = peak.max(value);
            let [r, g, b] = delta.map(|c| c.saturating_mul(8));
            result.extend_from_slice(&[r, g, b, 255]);
        }
    }
    let pixels = RgbaImage::from_raw(a.width(), a.height(), result)?;
    Some(Report {
        image: Surface {
            pic: Arc::new(still(pixels)),
            bgra: Vec::new(),
        },
        changed,
        peak,
    })
}

#[derive(Clone, Copy)]
struct Divider {
    horizontal: bool,
    start: i32,
    span: i32,
    line: i32,
    cross: i32,
}
impl Divider {
    fn new(
        horizontal: bool,
        bounds: (i32, i32),
        image: (i32, i32),
        pan: (i32, i32),
        fraction: f64,
    ) -> Self {
        // Keep the grip over the visible part of the photo after zoom or pan.
        let axis = |space: i32, extent: i32, offset: i32| {
            let space = space.max(1);
            let origin = (space - extent) / 2 + offset;
            let from = origin.max(0);
            let to = (origin + extent).min(space);
            if to > from {
                (from, to - from)
            } else {
                (0, space)
            }
        };
        let x = axis(bounds.0, image.0, pan.0);
        let y = axis(bounds.1, image.1, pan.1);
        let ((start, span), (base, height)) = if horizontal { (y, x) } else { (x, y) };
        Self {
            horizontal,
            start,
            span,
            line: start + (span as f64 * fraction).round() as i32,
            cross: base + height / 2,
        }
    }
    fn axis(self, x: i32, y: i32) -> i32 {
        if self.horizontal {
            y
        } else {
            x
        }
    }
    fn fraction(self, x: i32, y: i32, grab: i32) -> f64 {
        ((self.axis(x, y) - grab - self.start) as f64 / self.span as f64).clamp(0., 1.)
    }
    fn clips(self, w: i32, h: i32) -> [(i32, i32, i32, i32); 2] {
        if self.horizontal {
            [(0, 0, w, self.line), (0, self.line, w, h)]
        } else {
            [(0, 0, self.line, h), (self.line, 0, w, h)]
        }
    }
}

impl App {
    pub(super) fn comparison_id(&self) -> usize {
        match self.comparison.as_ref().map(|p| &p.mode) {
            Some(Mode::Wipe { .. }) => 250,
            Some(_) => 251,
            None => 0,
        }
    }
    pub(super) unsafe fn end_comparison(&mut self) {
        if let Some(view) = self.comparison.take() {
            if matches!(view.mode, Mode::Wipe { grab: Some(_), .. }) && GetCapture() == self.h {
                ReleaseCapture();
            }
            self.redraw = true;
        }
    }
    pub(super) unsafe fn check_comparison(&mut self) {
        if self
            .comparison
            .as_ref()
            .is_some_and(|p| !p.matches(self.pin.as_ref(), self.shown.as_ref()))
        {
            self.end_comparison();
        }
    }
    pub(super) unsafe fn start_comparison(&mut self, id: usize) {
        let toggle = self.comparison_id() == id;
        self.end_comparison();
        if toggle {
            return;
        }
        let en = self.tools.lang == "en";
        let (Some(before), Some(after)) = (&self.pin, &self.shown) else {
            popup(
                self.h,
                if en {
                    "Press B to pin the first photo, then open the second one."
                } else {
                    "Закрепите первую фотографию клавишей B и откройте вторую."
                },
            );
            return;
        };
        let (a, b) = (before.pic.clone(), after.pic.clone());
        if id == 251 && a.buf.dimensions() != b.buf.dimensions() {
            popup(
                self.h,
                if en {
                    "Pixel comparison needs two images of the same size. Use Shift+B for different sizes."
                } else {
                    "Для сравнения пикселей нужны снимки одного размера. Для разных размеров нажмите Shift+B."
                },
            );
            return;
        }
        if self.tools.blink {
            self.tool(117);
        }
        if self.anim.is_some() && !self.paused {
            self.command(17);
        }
        let mut preview = Preview {
            before: Arc::downgrade(&a),
            after: Arc::downgrade(&b),
            mode: Mode::Wipe {
                fraction: self.tools.opt.split.min(100) as f64 / 100.,
                grab: None,
            },
        };
        if id == 251 {
            let token = Arc::new(());
            let ticket = Arc::downgrade(&token);
            let tx = self.tx.clone();
            let hwnd = self.h as usize;
            thread::spawn(move || {
                let report = difference(&a.buf, &b.buf, &ticket);
                if ticket.strong_count() != 0 && tx.send(Reply::Compared(ticket, report)).is_ok() {
                    wake(hwnd);
                }
            });
            preview.mode = Mode::Waiting(token);
        }
        self.comparison = Some(preview);
    }
    pub(super) fn comparison_ready(&mut self, ticket: Weak<()>, report: Option<Report>) {
        let Some(view) = self.comparison.as_mut() else {
            return;
        };
        if !matches!(&view.mode, Mode::Waiting(token) if Arc::as_ptr(token)==ticket.as_ptr()) {
            return;
        }
        self.redraw = true;
        if let Some(report) = report {
            view.mode = Mode::Difference(report);
        } else {
            self.comparison = None;
            self.msg = if self.tools.lang == "en" {
                "Not enough memory to compare these photos"
            } else {
                "Недостаточно памяти для сравнения снимков"
            }
            .into();
        }
    }
    fn divider(&self) -> Option<Divider> {
        let Mode::Wipe { fraction, .. } = &self.comparison.as_ref()?.mode else {
            return None;
        };
        let (_, w, h) = self.area();
        let k = self.scale();
        let (a, b) = self.shown.as_ref()?.native_dims();
        let size = |v| ((v as f64 * k).round() as i32).max(1);
        Some(Divider::new(
            self.tools.opt.horizontal,
            (w, h),
            (size(a), size(b)),
            self.pan,
            *fraction,
        ))
    }
    pub(super) fn divider_hit(&self, x: i32, y: i32) -> bool {
        if self.tools.gallery || self.tools.panel != 0 || self.tools.picker {
            return false;
        }
        let Some(line) = self.divider() else {
            return false;
        };
        let (_, w, h) = self.area();
        let grip = (line.axis(y, x) - line.cross).abs() <= self.unit(16);
        (0..w).contains(&x)
            && (0..h).contains(&y)
            && (line.axis(x, y) - line.line).abs() <= self.unit(if grip { 20 } else { 8 })
    }
    pub(super) unsafe fn divider_cursor(&self) {
        let cursor = if self.tools.opt.horizontal {
            IDC_SIZENS
        } else {
            IDC_SIZEWE
        };
        SetCursor(LoadCursorW(null_mut(), cursor));
    }
    pub(super) unsafe fn grab_divider(&mut self, x: i32, y: i32) {
        let Some(line) = self.divider() else { return };
        self.drag = None;
        if let Some(Mode::Wipe { grab, .. }) = self.comparison.as_mut().map(|p| &mut p.mode) {
            *grab = Some(line.axis(x, y) - line.line);
            SetCapture(self.h);
            self.divider_cursor();
        }
    }
    pub(super) unsafe fn drag_divider(&mut self, x: i32, y: i32) -> bool {
        let Some(line) = self.divider() else {
            return false;
        };
        let Some(Mode::Wipe {
            fraction,
            grab: Some(grab),
        }) = self.comparison.as_mut().map(|p| &mut p.mode)
        else {
            return false;
        };
        *fraction = line.fraction(x, y, *grab);
        self.redraw = true;
        self.divider_cursor();
        true
    }
    pub(super) fn release_divider(&mut self) {
        if let Some(Mode::Wipe { grab, .. }) = self.comparison.as_mut().map(|p| &mut p.mode) {
            *grab = None;
        }
    }
    pub(super) fn center_divider(&mut self) {
        if let Some(Mode::Wipe { fraction, .. }) = self.comparison.as_mut().map(|p| &mut p.mode) {
            *fraction = 0.5;
            self.redraw = true;
        }
    }
    pub(super) unsafe fn paint_comparison(
        &self,
        d: HDC,
        w: i32,
        h: i32,
        draw: impl Fn(&Surface, i32, i32, f64, (i32, i32)),
    ) -> Option<String> {
        let view = self.comparison.as_ref()?;
        let (a, b) = (self.pin.as_ref()?, self.shown.as_ref()?);
        let en = self.tools.lang == "en";
        let k = self.scale();
        let label = match &view.mode {
            Mode::Wipe { .. } => {
                let line = self.divider()?;
                let (aw, ah) = a.dims();
                let (bw, bh) = b.dims();
                let first = k * (bw as f64 / aw as f64).min(bh as f64 / ah as f64);
                let mut clips = line.clips(w, h);
                if self.tools.opt.rtl {
                    clips.reverse();
                }
                for ((l, t, r, bottom), (s, z)) in clips.into_iter().zip([(a, first), (b, k)]) {
                    if r <= l || bottom <= t {
                        continue;
                    }
                    let saved = SaveDC(d);
                    if saved != 0 {
                        IntersectClipRect(d, l, t, r, bottom);
                        draw(s, 0, w, z, self.pan);
                        RestoreDC(d, saved);
                    }
                }
                self.paint_divider(d, w, h, line, en);
                if en {
                    "Drag the divider   ·   Double-click to center   ·   Esc to exit"
                } else {
                    "Тяните границу   ·   Двойной щелчок по ней — в центр   ·   Esc — выйти"
                }
                .to_owned()
            }
            Mode::Waiting(_) => {
                draw(b, 0, w, k, self.pan);
                if en {
                    "Comparing pixels…"
                } else {
                    "Сравниваю пиксели…"
                }
                .to_owned()
            }
            Mode::Difference(report) => {
                draw(&report.image, 0, w, k, self.pan);
                let count = a.pic.buf.len() / 4;
                let n = report.changed;
                let peak = report.peak;
                if en {
                    format!("RGBA ×8   ·   {n} / {count} pixels changed   ·   Max Δ {peak}/255   ·   Esc to exit")
                } else {
                    format!("RGBA ×8   ·   Отличаются {n} из {count} пикселей   ·   Макс. Δ {peak}/255   ·   Esc — выйти")
                }
            }
        };
        Some(format!("{label}    ·    {:.1}%", k * 100.))
    }
    unsafe fn paint_divider(&self, d: HDC, w: i32, h: i32, line: Divider, en: bool) {
        let colors = theme::current();
        let u = |v| self.unit(v);
        let fg = bgr(colors.on_accent());
        let accent = bgr(colors.accent);
        let bg = bgr(colors.button);
        let saved = SaveDC(d);
        if saved == 0 {
            return;
        }
        IntersectClipRect(d, 0, 0, w, h);
        let bounds = |a, b, c, e| {
            if line.horizontal {
                (b, a, e, c)
            } else {
                (a, b, c, e)
            }
        };
        for (width, color) in [(u(2).max(2), bg), (u(1).max(1), accent)] {
            let (x, y, r, b) = bounds(
                line.line - width,
                0,
                line.line + width,
                if line.horizontal { w } else { h },
            );
            bar::boxfill(d, x, y, r, b, color, 0);
        }
        let (x, y, r, b) = bounds(
            line.line - u(20),
            line.cross - u(14),
            line.line + u(20),
            line.cross + u(14),
        );
        bar::boxfill(d, x, y, r, b, accent, u(24));
        home::text(
            d,
            if line.horizontal { "↕" } else { "↔" },
            RECT {
                left: x,
                top: y,
                right: r,
                bottom: b,
            },
            u(21),
            600,
            fg,
            false,
        );
        let mut titles = if en {
            ["Before", "After"]
        } else {
            ["До", "После"]
        };
        if self.tools.opt.rtl {
            titles.reverse();
        }
        for (i, ((l, t, r, b), title)) in line.clips(w, h).into_iter().zip(titles).enumerate() {
            if r - l < u(114) || b - t < u(68) {
                continue;
            }
            let x = if i == 0 || line.horizontal {
                l + u(14)
            } else {
                r - u(100)
            };
            let y = if i == 0 || !line.horizontal {
                t + u(14)
            } else {
                b - u(42)
            };
            let rect = RECT {
                left: x,
                top: y,
                right: x + u(86),
                bottom: y + u(28),
            };
            bar::boxfill(d, x, y, rect.right, rect.bottom, bg, u(16));
            home::text(
                d,
                title,
                rect,
                u(14),
                600,
                bgr(readable(colors.text, colors.button)),
                false,
            );
        }
        RestoreDC(d, saved);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn raw_rgba_counts_alpha_and_clamps_only_the_preview() {
        let handle = Arc::new(());
        let a = RgbaImage::from_pixel(4, 1, Rgba([4, 20, 30, 80]));
        let mut b = a.clone();
        b[(1, 0)] = Rgba([2, 24, 30, 80]);
        b[(2, 0)] = Rgba([4, 20, 30, 79]);
        b[(3, 0)] = Rgba([4, 20, 230, 80]);
        let report = difference(&a, &b, &Arc::downgrade(&handle)).unwrap();
        assert_eq!((report.changed, report.peak), (3, 200));
        assert_eq!(
            report.image.pixels(),
            &[0, 0, 0, 255, 16, 32, 0, 255, 8, 8, 8, 255, 0, 0, 255, 255]
        );
        assert_eq!(a[(3, 0)][2], 30);
        assert_eq!(b[(3, 0)][2], 230);
    }

    #[test]
    fn identical_mismatched_and_cancelled_pairs() {
        let handle = Arc::new(());
        let ticket = Arc::downgrade(&handle);
        let a = RgbaImage::new(257, 256);
        let result = difference(&a, &a, &ticket).unwrap();
        assert_eq!((result.changed, result.peak), (0, 0));
        assert!(difference(&a, &RgbaImage::new(256, 257), &ticket).is_none());
        drop(handle);
        assert!(difference(&a, &a, &ticket).is_none());
    }

    #[test]
    fn divider_tracks_visible_photo_without_jumping_or_leaking_past_edges() {
        let vertical = Divider::new(false, (1600, 900), (800, 600), (100, 0), 0.25);
        assert_eq!(
            (vertical.start, vertical.span, vertical.line),
            (500, 800, 700)
        );
        assert_eq!(vertical.fraction(710, 250, 10), 0.25);
        assert_eq!(vertical.fraction(-100, 200, 10), 0.);
        assert_eq!(vertical.fraction(2400, 200, 10), 1.);
        assert_eq!(
            vertical.clips(1600, 900),
            [(0, 0, 700, 900), (700, 0, 1600, 900)]
        );
        let horizontal = Divider::new(true, (720, 480), (1920, 1080), (0, 0), 0.5);
        assert_eq!(horizontal.fraction(32, 110, -10), 0.25);
        assert_eq!(
            horizontal.clips(720, 480),
            [(0, 0, 720, 240), (0, 240, 720, 480)]
        );
        let offscreen = Divider::new(false, (720, 480), (640, 400), (-2000, 0), 0.5);
        assert_eq!(offscreen.line, 360);
    }

    #[test]
    fn both_languages_find_the_same_commands() {
        for (id, ru, en) in [
            (250, "До / После", "Before / After"),
            (251, "Разница пикселей", "Pixel difference"),
        ] {
            for needle in [ru, en] {
                assert_eq!(COMMANDS[commands(needle)[0]].1, id);
            }
            assert!(lang::label("en", id).unwrap().contains(en));
        }
    }

    #[test]
    #[ignore = "Requires a Win32 desktop for an isolated hidden window"]
    fn hidden_window_preview_preserves_original_and_history() {
        unsafe {
            let h = CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                null(),
                WS_POPUP,
                0,
                0,
                640,
                480,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            assert!(!h.is_null());
            let mut app = App::with_tools(h, actions::Tools::default());
            app.tools.opt.split = 50;
            let solid = |rgba| {
                Surface::new(
                    Arc::new(still(RgbaImage::from_pixel(640, 480, Rgba(rgba)))),
                    false,
                )
            };
            app.shown = Some(solid([255, 0, 0, 255]));
            app.command(18);
            app.shown = Some(solid([0, 0, 255, 255]));
            let original = app.shown.as_ref().unwrap().pic.clone();
            app.command(250);
            app.paint();
            assert_eq!(app.area().0, 0);
            assert!(app.divider_hit(320, 120));
            let sample = |app: &App, x, y| GetPixel(app.back.borrow().dc, x, y);
            assert_eq!(sample(&app, 120, 130), 0xff);
            assert_eq!(sample(&app, 490, 130), 0xff0000);
            app.tools.opt.horizontal = true;
            app.paint();
            assert_eq!(sample(&app, 280, 120), 0xff);
            assert_eq!(sample(&app, 280, 310), 0xff0000);
            app.command(251);
            let result = app
                .rx
                .recv_timeout(std::time::Duration::from_secs(4))
                .unwrap();
            let Reply::Compared(ticket, report) = result else {
                panic!("unexpected reply")
            };
            app.comparison_ready(ticket, report);
            app.paint();
            assert_eq!(sample(&app, 280, 160), 0xff00ff);
            assert!(Arc::ptr_eq(&app.shown.as_ref().unwrap().pic, &original));
            assert!(app.tools.undo.is_empty() && app.tools.redo.is_empty());
            app.event(WM_KEYDOWN, 27, 0);
            assert_eq!(app.comparison_id(), 0);
            assert_eq!(app.area().0, 320);
            app.command(250);
            app.shown = Some(solid([0, 128, 0, 255]));
            app.check_comparison();
            assert_eq!(app.comparison_id(), 0);
            drop(app);
            DestroyWindow(h);
        }
    }
}
