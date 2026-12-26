//! Transport strip. Geometry is shared by hit testing and the two renderers.
use super::*;
mod popup;
use std::cell::RefCell;
use tiny_skia::{
    Color, FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, Stroke, Transform,
};

const HEIGHT: f32 = 64.;
const DOUBLE_MS: u32 = 280;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Zone {
    #[default]
    Video,
    Padding,
    Play,
    Seek,
    Mute,
    Level,
    Audio,
    Captions,
    Full,
}
#[derive(Clone, Copy)]
struct Layout {
    scale: f32,
    width: f32,
    height: i32,
    left: f32,
    right: f32,
    speaker: f32,
    clock: bool,
    level: bool,
}
impl Layout {
    fn new(w: i32, h: i32) -> Self {
        let scale = (w as f32 / 1160.)
            .clamp(1., 1.65)
            .min((w as f32 / 282.).min(h as f32 / HEIGHT))
            .max(0.01);
        let width = w as f32 / scale;
        let level = width >= 450.;
        let clock = width >= 610.;
        let speaker = width - if level { 248. } else { 156. };
        Self {
            scale,
            width,
            height: (HEIGHT * scale).round() as i32,
            left: if clock { 151. } else { 74. },
            right: speaker - if clock { 114. } else { 36. },
            speaker,
            clock,
            level,
        }
    }
    fn hit(&self, x: f32, y: f32) -> Zone {
        if y < 0. {
            return Zone::Video;
        }
        if y > HEIGHT || (y - 32.).abs() > 24. {
            return Zone::Padding;
        }
        if (x - 35.).abs() <= 23. {
            Zone::Play
        } else if x >= self.left - 12. && x <= self.right + 12. {
            Zone::Seek
        } else if (x - self.speaker).abs() <= 17. {
            Zone::Mute
        } else if self.level && x >= self.speaker + 18. && x <= self.width - 135. {
            Zone::Level
        } else if (x - (self.width - 111.)).abs() <= 20. {
            Zone::Audio
        } else if (x - (self.width - 70.)).abs() <= 20. {
            Zone::Captions
        } else if (x - (self.width - 29.)).abs() <= 20. {
            Zone::Full
        } else {
            Zone::Padding
        }
    }
    fn fraction(&self, x: f32, zone: Zone) -> f64 {
        let (a, b) = if zone == Zone::Level {
            (self.speaker + 28., self.width - 146.)
        } else {
            (self.left, self.right)
        };
        ((x - a) / (b - a)).clamp(0., 1.) as f64
    }
}
#[derive(Clone, Copy, Default, PartialEq)]
struct Look {
    hot: Zone,
    drag: Option<Zone>,
    fraction: f64,
}
#[derive(Default)]
struct Pointer {
    look: Look,
    down: Option<(Zone, i32, i32, u32)>,
    single: Option<(i32, i32, u32)>,
}
impl Pointer {
    fn delay(&self, now: u32, timeout: i32) -> i32 {
        if let Some((_, _, at)) = self.single {
            let left = DOUBLE_MS.saturating_sub(now.wrapping_sub(at)) as i32;
            if timeout < 0 {
                return left;
            }
            return timeout.min(left);
        }
        timeout
    }
    fn expire(&mut self, now: u32) -> i32 {
        if self
            .single
            .is_some_and(|(_, _, at)| now.wrapping_sub(at) >= DOUBLE_MS)
        {
            self.single = None;
            return ' ' as i32;
        }
        0
    }
    fn mouse(&mut self, kind: u32, x: i32, y: i32, at: u32, w: i32, h: i32) -> char {
        let layout = Layout::new(w, h);
        let local = x as f32 / layout.scale;
        let hot = layout.hit(local, (y - h + layout.height) as f32 / layout.scale);
        let before = self.look;
        self.look.hot = hot;
        if kind == SDL_MOUSEBUTTONDOWN {
            self.down = Some((hot, x, y, at));
            if hot != Zone::Video {
                self.single = None;
            }
            if matches!(hot, Zone::Level | Zone::Seek) {
                self.look.drag = Some(hot);
            }
        }
        if let Some(zone) = self.look.drag {
            self.look.fraction = layout.fraction(local, zone);
            if kind == SDL_MOUSEBUTTONUP {
                self.look.drag = None;
                self.down = None;
                return if zone == Zone::Seek { 's' } else { 'v' };
            }
            return if zone == Zone::Seek { 'r' } else { 'v' };
        }
        if hot == Zone::Seek {
            self.look.fraction = layout.fraction(local, hot);
        }
        if kind == SDL_MOUSEBUTTONUP {
            if let Some((z, px, py, t)) = self.down.take().filter(|(z, ..)| *z == hot) {
                match z {
                    Zone::Play => return ' ',
                    Zone::Mute => return 'm',
                    Zone::Audio => return 'T',
                    Zone::Captions => return 'J',
                    Zone::Full => return 'f',
                    Zone::Video
                        if px.abs_diff(x) <= 6
                            && py.abs_diff(y) <= 6
                            && at.wrapping_sub(t) < 500 =>
                    {
                        // Do not use SDL's click count. Only two completed, nearby
                        // video clicks can be paired. Neither toggles pause in a pair.
                        if self.single.take().is_some_and(|(sx, sy, time)| {
                            at.wrapping_sub(time) < DOUBLE_MS
                                && sx.abs_diff(x) <= 6
                                && sy.abs_diff(y) <= 6
                        }) {
                            return 'f';
                        }
                        self.single = Some((x, y, at));
                    }
                    _ => {}
                }
            }
        }
        if self.look != before {
            'r'
        } else {
            'u'
        }
    }
    fn cancel(&mut self) -> char {
        self.down = None;
        self.single = None;
        self.look.hot = Zone::Video;
        if self.look.drag.take() == Some(Zone::Seek) {
            's'
        } else {
            'r'
        }
    }
}

#[derive(Default)]
struct Panel {
    popup: popup::Popup,
    mouse: Pointer,
    hand: *mut SDL_Cursor,
    texture: *mut SDL_Texture,
    image: Option<Pixmap>,
    key: Option<View>,
}
thread_local! {static PANEL:RefCell<Panel>=RefCell::new(Panel::default());}
pub(super) unsafe fn release() {
    PANEL.with(|cell| {
        let mut panel = cell.take();
        panel.popup.release();
        if panel.mouse.look.drag.is_some() {
            SDL_CaptureMouse(SDL_FALSE);
        }
        if !panel.texture.is_null() {
            SDL_DestroyTexture(panel.texture);
        }
        if !panel.hand.is_null() {
            SDL_SetCursor(SDL_GetDefaultCursor());
            SDL_FreeCursor(panel.hand);
        }
    })
}
pub(super) unsafe fn reset_pointer() {
    PANEL.with(|cell| {
        let mut p = cell.borrow_mut();
        let old = p.mouse.look;
        p.mouse.cancel();
        p.cursor(old);
    })
}
pub(crate) unsafe fn begin_preview(video: Ptr, path: &std::path::Path) {
    let Some(Native::Video(v)) = video
        .cast::<Stream>()
        .as_ref()
        .and_then(|s| s.native.as_ref())
    else {
        return;
    };
    PANEL.with(|cell| {
        let mut p = cell.borrow_mut();
        p.popup.thumbs = v.preview_source(path).map(native::preview::Thumbnails::new);
    });
}
pub(crate) fn update_preview(total: f64) -> bool {
    PANEL.with(|cell| {
        let mut p = cell.borrow_mut();
        let look = p.mouse.look;
        let t = (look.drag.unwrap_or(look.hot) == Zone::Seek).then_some(look.fraction * total);
        p.popup
            .thumbs
            .as_mut()
            .is_some_and(|thumbs| thumbs.update(t))
    })
}
pub(crate) fn preview_wait() -> bool {
    PANEL.with(|cell| {
        cell.borrow()
            .popup
            .thumbs
            .as_ref()
            .is_some_and(|t| t.pending)
    })
}
pub(crate) fn scrubbing() -> Option<f64> {
    PANEL.with(|cell| {
        let p = cell.borrow();
        (p.mouse.look.drag == Some(Zone::Seek)).then_some(p.mouse.look.fraction)
    })
}
pub(crate) fn over_controls() -> bool {
    PANEL.with(|cell| {
        let look = cell.borrow().mouse.look;
        look.drag.is_some() || look.hot != Zone::Video
    })
}
impl Panel {
    unsafe fn cursor(&mut self, old: Look) {
        let now = self.mouse.look;
        if old.drag.is_some() != now.drag.is_some() {
            SDL_CaptureMouse(if now.drag.is_some() {
                SDL_TRUE
            } else {
                SDL_FALSE
            });
        }
        let hand = |l: Look| l.drag.is_some() || !matches!(l.hot, Zone::Video | Zone::Padding);
        if hand(old) != hand(now) {
            if hand(now) {
                if self.hand.is_null() {
                    self.hand = SDL_CreateSystemCursor(SDL_SYSTEM_CURSOR_HAND);
                }
                if !self.hand.is_null() {
                    SDL_SetCursor(self.hand);
                }
            } else {
                SDL_SetCursor(SDL_GetDefaultCursor());
            }
        }
    }
}
pub(crate) unsafe fn event(timeout: i32, fraction: &mut f64) -> i32 {
    PANEL.with(|cell| {
        let mut p = cell.borrow_mut();
        let mut e: SDL_Event = zeroed();
        let wait = p.mouse.delay(SDL_GetTicks(), timeout);
        if SDL_WaitEventTimeout(&mut e, wait) == 0 {
            return p.mouse.expire(SDL_GetTicks());
        }
        let old = p.mouse.look;
        let key = match e.type_ {
            SDL_QUIT => 'q',
            SDL_WINDOWEVENT => match e.window.event as u32 {
                SDL_WINDOWEVENT_EXPOSED | SDL_WINDOWEVENT_SIZE_CHANGED => 'r',
                SDL_WINDOWEVENT_FOCUS_LOST | SDL_WINDOWEVENT_MINIMIZED => p.mouse.cancel(),
                SDL_WINDOWEVENT_LEAVE if old.drag.is_none() => {
                    p.mouse.look.hot = Zone::Video;
                    'r'
                }
                _ => return p.mouse.expire(SDL_GetTicks()),
            },
            SDL_MOUSEWHEEL => {
                if e.wheel.y > 0 {
                    '+'
                } else {
                    '-'
                }
            }
            SDL_MOUSEBUTTONDOWN | SDL_MOUSEBUTTONUP | SDL_MOUSEMOTION => {
                let (mut w, mut h) = (0, 0);
                SDL_GetWindowSize(WINDOW, &mut w, &mut h);
                let (x, y, at) = if e.type_ == SDL_MOUSEMOTION {
                    // Only merge adjacent moves. A button release must stay in order.
                    let mut next: SDL_Event = zeroed();
                    for _ in 0..128 {
                        if SDL_PeepEvents(
                            &mut next,
                            1,
                            SDL_PEEKEVENT,
                            SDL_FIRSTEVENT,
                            SDL_LASTEVENT,
                        ) != 1
                            || next.type_ != SDL_MOUSEMOTION
                        {
                            break;
                        }
                        if SDL_PeepEvents(
                            &mut next,
                            1,
                            SDL_GETEVENT,
                            SDL_MOUSEMOTION,
                            SDL_MOUSEMOTION,
                        ) != 1
                        {
                            break;
                        }
                        e = next;
                    }
                    (e.motion.x, e.motion.y, e.motion.timestamp)
                } else {
                    if e.button.button != SDL_BUTTON_LEFT as u8 {
                        if e.button.button == 3
                            && e.type_ == SDL_MOUSEBUTTONDOWN
                            && old.drag.is_none()
                        {
                            p.mouse.single = None;
                            return 'p' as i32;
                        }
                        return 0;
                    }
                    (e.button.x, e.button.y, e.button.timestamp)
                };
                p.mouse.mouse(e.type_, x, y, at, w, h)
            }
            SDL_KEYDOWN => {
                p.mouse.single = None;
                match e.key.keysym.sym as u32 {
                    SDLK_ESCAPE => 'q',
                    _ if old.drag.is_some() => return 0,
                    SDLK_LEFT => '<',
                    SDLK_RIGHT => '>',
                    SDLK_UP => '+',
                    SDLK_DOWN => '-',
                    SDLK_RETURN => 'f',
                    // The sliders use internal event codes, not keyboard shortcuts.
                    v if v == 's' as u32 || v == 'v' as u32 => return 0,
                    v => return v as i32,
                }
            }
            _ => return p.mouse.expire(SDL_GetTicks()),
        };
        p.cursor(old);
        *fraction = p.mouse.look.fraction;
        if key == 'u' || key == 'r' {
            let click = p.mouse.expire(SDL_GetTicks());
            if click != 0 {
                return click;
            }
        }
        key as i32
    })
}
type Rgb = [u8; 3];
const MINT: Rgb = [88, 231, 208];
const WHITE: Rgb = [244, 248, 255];
const MUTED: Rgb = [177, 189, 207];
const INK: Rgb = [13, 27, 35];
struct Canvas<'a> {
    img: &'a mut Pixmap,
    tr: Transform,
}
impl Canvas<'_> {
    fn path(&mut self, p: Option<Path>, rgb: Rgb, weight: f32) {
        let Some(path) = p else {
            return;
        };
        let mut paint = Paint::default();
        paint.anti_alias = true;
        paint.set_color_rgba8(rgb[0], rgb[1], rgb[2], 255);
        if weight > 0. {
            let style = Stroke {
                width: weight,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Default::default()
            };
            self.img.stroke_path(&path, &paint, &style, self.tr, None);
        } else {
            self.img
                .fill_path(&path, &paint, FillRule::Winding, self.tr, None);
        }
    }
    fn dot(&mut self, x: f32, y: f32, r: f32, rgb: Rgb) {
        self.path(PathBuilder::from_circle(x, y, r), rgb, 0.);
    }
    fn line(&mut self, a: f32, b: f32, c: f32, d: f32, rgb: Rgb, weight: f32) {
        let mut p = PathBuilder::new();
        p.move_to(a, b);
        p.line_to(c, d);
        self.path(p.finish(), rgb, weight);
    }
    fn rail(&mut self, a: f32, b: f32, t: f32, hot: bool, small: bool, hover: Option<f32>) {
        let x = a + (b - a) * t;
        let thickness = if hot { 6. } else { 4. };
        self.line(a, 32., b, 32., [61, 73, 94], thickness);
        if let Some(v) = hover {
            self.line(a, 32., a + (b - a) * v, 32., [116, 137, 161], thickness);
        }
        let fill = if small && !hot { [199, 211, 226] } else { MINT };
        if x > a {
            self.line(a, 32., x, 32., fill, thickness);
        }
        let r = if small { 4.5 } else { 6. };
        let r = if hot { r + 1.75 } else { r };
        self.dot(x, 32., r + 1., [25, 36, 50]);
        self.dot(x, 32., r, WHITE);
    }
    fn play(&mut self, paused: bool, hot: bool) {
        self.dot(
            35.,
            32.,
            if hot { 20. } else { 18. },
            if hot { [138, 250, 230] } else { MINT },
        );
        if paused {
            let mut p = PathBuilder::new();
            p.move_to(30., 25.8);
            p.quad_to(30., 23.6, 32., 24.65);
            p.line_to(43., 30.65);
            p.quad_to(45.3, 32., 43., 33.35);
            p.line_to(32., 39.35);
            p.quad_to(30., 40.4, 30., 38.2);
            p.close();
            self.path(p.finish(), INK, 0.);
        } else {
            for x in [31.6, 38.4] {
                self.line(x, 26.5, x, 37.5, INK, 3.9);
            }
        }
    }
    fn speaker(&mut self, x: f32, vol: i32, hot: bool) {
        let color = if hot { MINT } else { WHITE };
        let mut p = PathBuilder::new();
        p.move_to(x - 10., 29.);
        p.line_to(x - 6.5, 29.);
        p.line_to(x - 1., 24.5);
        p.line_to(x - 1., 39.5);
        p.line_to(x - 6.5, 35.);
        p.line_to(x - 10., 35.);
        p.close();
        self.path(p.finish(), color, 1.85);
        if vol == 0 {
            self.line(x + 4., 29., x + 10., 35., color, 1.9);
            self.line(x + 4., 35., x + 10., 29., color, 1.9);
        } else {
            let mut p = PathBuilder::new();
            p.move_to(x + 3., 28.4);
            p.quad_to(x + 6.6, 32., x + 3., 35.6);
            if vol > 45 {
                p.move_to(x + 6.5, 25.2);
                p.quad_to(x + 13.3, 32., x + 6.5, 38.8);
            }
            self.path(p.finish(), color, 1.85);
        }
    }
    fn tracks(&mut self, width: f32, hot: Zone) {
        let x = width - 111.;
        let color = if hot == Zone::Audio { MINT } else { WHITE };
        for (i, h) in [3., 6., 9., 5., 2.5].into_iter().enumerate() {
            let x = x + (i as f32 - 2.) * 4.;
            self.line(x, 32. - h, x, 32. + h, color, 2.1);
        }
        let x = width - 70.;
        let color = if hot == Zone::Captions { MINT } else { WHITE };
        let mut p = PathBuilder::new();
        p.move_to(x - 7., 24.5);
        p.line_to(x + 7., 24.5);
        p.quad_to(x + 10., 24.5, x + 10., 27.5);
        p.line_to(x + 10., 36.5);
        p.quad_to(x + 10., 39.5, x + 7., 39.5);
        p.line_to(x - 7., 39.5);
        p.quad_to(x - 10., 39.5, x - 10., 36.5);
        p.line_to(x - 10., 27.5);
        p.quad_to(x - 10., 24.5, x - 7., 24.5);
        p.close();
        self.path(p.finish(), color, 1.8);
        for (a, b, y) in [
            (-6., -3., 30.),
            (0.5, 6., 30.),
            (-6., 1., 34.),
            (4.5, 6., 34.),
        ] {
            self.line(x + a, y, x + b, y, color, 1.7);
        }
    }
    fn full(&mut self, x: f32, active: bool, hot: bool) {
        let mut p = PathBuilder::new();
        for dx in [-1., 1.] {
            for dy in [-1., 1.] {
                let (a, b) = if active { (3., 8.5) } else { (8., 3.) };
                p.move_to(x + dx * b, 32. + dy * a);
                p.line_to(x + dx * a, 32. + dy * a);
                p.line_to(x + dx * a, 32. + dy * b);
            }
        }
        self.path(p.finish(), if hot { MINT } else { WHITE }, 2.);
    }
    // Tabular numerals are paths so Linux and Windows need no installed UI fonts.
    fn clock(&mut self, center: f32, sec: u32, wide: bool, color: Rgb) {
        let digits = [
            sec / 36000 % 10,
            sec / 3600 % 10,
            10,
            sec / 600 % 6,
            sec / 60 % 10,
            10,
            sec / 10 % 6,
            sec % 10,
        ];
        let mut x = center - if wide { 32.75 } else { 20.45 };
        for &n in &digits[if wide { 0 } else { 3 }..] {
            let mut p = PathBuilder::new();
            match n {
                0 => {
                    p.move_to(x, 32.);
                    p.cubic_to(x, 24.6, x + 6.5, 24.6, x + 6.5, 32.);
                    p.cubic_to(x + 6.5, 39.4, x, 39.4, x, 32.);
                    p.close();
                }
                1 => {
                    p.move_to(x + 0.9, 28.7);
                    p.line_to(x + 4., 26.7);
                    p.line_to(x + 4., 37.4);
                }
                2 => {
                    p.move_to(x, 29.3);
                    p.cubic_to(x + 0.5, 25.1, x + 7.1, 25.8, x + 6.1, 30.);
                    p.quad_to(x + 6., 31.4, x, 37.3);
                    p.line_to(x + 6.5, 37.3);
                }
                3 => {
                    p.move_to(x, 28.3);
                    p.cubic_to(x + 2.2, 24.8, x + 9., 27., x + 5., 31.);
                    p.quad_to(x + 4.2, 31.7, x + 2.3, 31.7);
                    p.cubic_to(x + 9.2, 31.4, x + 6.6, 40.8, x, 36.3);
                }
                4 => {
                    p.move_to(x + 5.2, 37.4);
                    p.line_to(x + 5.2, 26.7);
                    p.line_to(x - 0.4, 34.);
                    p.line_to(x + 6.8, 34.);
                }
                5 => {
                    p.move_to(x + 6., 26.7);
                    p.line_to(x + 0.8, 26.7);
                    p.line_to(x + 0.4, 31.4);
                    p.cubic_to(x + 8., 28.3, x + 8.8, 40.8, x, 36.6);
                }
                6 | 9 => {
                    p.move_to(x + 5.9, 27.);
                    p.cubic_to(x + 1., 25., x - 0.1, 29.6, x, 33.4);
                    p.cubic_to(x + 0.1, 39.3, x + 6.6, 38.4, x + 6.4, 34.1);
                    p.cubic_to(x + 6.2, 30., x, 30.3, x, 34.1);
                }
                7 => {
                    p.move_to(x, 26.7);
                    p.line_to(x + 6.6, 26.7);
                    p.line_to(x + 1.6, 37.4);
                }
                8 => {
                    for (y, r) in [(29.15, 2.65), (34.7, 3.05)] {
                        p.move_to(x + 3.2 - r, y);
                        p.cubic_to(x + 3.2 - r, y - 3.65, x + 3.2 + r, y - 3.65, x + 3.2 + r, y);
                        p.cubic_to(x + 3.2 + r, y + 3.65, x + 3.2 - r, y + 3.65, x + 3.2 - r, y);
                        p.close();
                    }
                }
                _ => {
                    self.dot(x + 1., 29.5, 1., color);
                    self.dot(x + 1., 35.1, 1., color);
                    x += 5.;
                    continue;
                }
            }
            let mut path = p.finish();
            if n == 9 {
                path = path.and_then(|v| {
                    v.transform(Transform::from_row(-1., 0., 0., -1., 2. * x + 6.5, 64.))
                });
            }
            self.path(path, color, 1.52);
            x += 9.8;
        }
    }
}
#[derive(PartialEq)]
struct View {
    w: i32,
    h: i32,
    logical_w: i32,
    logical_h: i32,
    paused: bool,
    full: bool,
    volume: i32,
    hot: Zone,
    elapsed: u32,
    total: u32,
    progress: i32,
    hover: Option<i32>,
}
impl View {
    fn paint(&self, img: &mut Pixmap, l: Layout) {
        img.fill(Color::from_rgba8(20, 26, 37, 255));
        let tr = Transform::from_scale(self.w as f32 / l.width, self.h as f32 / HEIGHT);
        let mut c = Canvas { img, tr };
        c.line(0., 0., l.width, 0., [51, 61, 77], 1.6);
        c.play(self.paused, self.hot == Zone::Play);
        c.speaker(l.speaker, self.volume, self.hot == Zone::Mute);
        c.tracks(l.width, self.hot);
        c.full(l.width - 29., self.full, self.hot == Zone::Full);
        if l.level {
            c.rail(
                l.speaker + 28.,
                l.width - 146.,
                self.volume as f32 / 100.,
                self.hot == Zone::Level,
                true,
                None,
            );
        }
        if l.clock {
            let wide = self.total >= 3600;
            c.clock(
                101.,
                self.elapsed,
                wide,
                if self.hot == Zone::Seek { MINT } else { WHITE },
            );
            c.clock(l.right + 50., self.total, wide, MUTED);
        }
        let units = (4 * self.w) as f32;
        c.rail(
            l.left,
            l.right,
            self.progress as f32 / units,
            self.hot == Zone::Seek,
            false,
            self.hover.map(|x| x as f32 / units),
        );
    }
}
pub(super) unsafe fn draw(pos: f64, total: f64, paused: i32, volume: i32, w: i32, h: i32) {
    let (mut lw, mut lh) = (0, 0);
    SDL_GetWindowSize(WINDOW, &mut lw, &mut lh);
    if lw < 1 || lh < 1 || w < 1 || h < 1 {
        return;
    }
    let l = Layout::new(lw, lh);
    let height = ((l.height as f64 * h as f64 / lh as f64).round() as i32).clamp(1, h);
    PANEL.with(|cell| {
        let mut panel = cell.borrow_mut();
        let p = &mut *panel;
        let look = p.mouse.look;
        let hot = look.drag.unwrap_or(look.hot);
        let progress = if look.drag == Some(Zone::Seek) {
            look.fraction
        } else if total > 0. {
            (pos / total).clamp(0., 1.)
        } else {
            0.
        };
        let quant = |v: f64| (4. * w as f64 * v).round() as i32;
        let view = View {
            w,
            h: height,
            logical_w: lw,
            logical_h: lh,
            paused: paused != 0,
            full: SDL_GetWindowFlags(WINDOW) & SDL_WINDOW_FULLSCREEN != 0,
            volume,
            hot,
            elapsed: if look.drag == Some(Zone::Seek) {
                (look.fraction * total) as u32
            } else {
                pos as u32
            },
            total: total as u32,
            progress: quant(progress),
            hover: (hot == Zone::Seek && look.drag.is_none()).then(|| quant(look.fraction)),
        };
        let resize = p
            .image
            .as_ref()
            .is_none_or(|img| img.width() != w as u32 || img.height() != height as u32);
        if resize {
            if !p.texture.is_null() {
                SDL_DestroyTexture(p.texture);
                p.texture = null_mut();
            }
            p.image = Pixmap::new(w as u32, height as u32);
            p.key = None;
        }
        let Some(img) = p.image.as_mut() else { return };
        let changed = p.key.as_ref() != Some(&view);
        if changed {
            view.paint(img, l);
            p.key = Some(view);
        }
        if hot == Zone::Seek && total > 0. {
            p.popup.draw(
                w,
                h - height,
                l,
                look.fraction,
                look.fraction * total,
                total >= 3600.,
            );
        }
        if ten_active() {
            SCREEN.with(|s| s.borrow_mut().as_mut().unwrap().panel(img.data(), height));
        } else {
            if p.texture.is_null() {
                p.texture = SDL_CreateTexture(
                    RENDERER,
                    SDL_PIXELFORMAT_RGBA32,
                    SDL_TEXTUREACCESS_STREAMING as _,
                    w,
                    height,
                );
                if p.texture.is_null() {
                    p.key = None;
                    return;
                }
            }
            if changed
                && SDL_UpdateTexture(p.texture, null(), img.data().as_ptr().cast(), 4 * w) != 0
            {
                p.key = None;
                return;
            }
            SDL_RenderCopy(
                RENDERER,
                p.texture,
                null(),
                &SDL_Rect {
                    x: 0,
                    y: h - height,
                    w,
                    h: height,
                },
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    fn click(p: &mut Pointer, x: i32, y: i32, t: u32) -> char {
        p.mouse(SDL_MOUSEBUTTONDOWN, x, y, t, 960, 540);
        p.mouse(SDL_MOUSEBUTTONUP, x, y, t + 25, 960, 540)
    }
    #[test]
    fn video_click_pairing() {
        let mut p = Pointer::default();
        assert_ne!(click(&mut p, 200, 100, 50), 'f');
        assert_eq!(p.expire(76), 0);
        assert_eq!(p.expire(355), ' ' as i32);
        assert_ne!(click(&mut p, 200, 100, 900), 'f');
        assert_ne!(click(&mut p, 350, 100, 980), 'f');
        assert_eq!(click(&mut p, 352, 101, 1100), 'f');
        assert_eq!(p.expire(1500), 0);
        assert_ne!(click(&mut p, 352, 101, 1600), 'f');
        assert_ne!(click(&mut p, 352, 101, 2200), 'f');
        p.cancel();
        assert_ne!(click(&mut p, 352, 101, 2260), 'f');
        assert_eq!(click(&mut p, 330, 508, 2320), 's');
        assert_ne!(click(&mut p, 352, 101, 2380), 'f');
    }
    #[test]
    fn controls_are_not_video_clicks() {
        let mut p = Pointer::default();
        for (x, action) in [
            (35, ' '),
            (445, 's'),
            (712, 'm'),
            (764, 'v'),
            (849, 'T'),
            (890, 'J'),
            (931, 'f'),
        ] {
            for i in 0..5 {
                assert_eq!(click(&mut p, x, 508, 100 * i), action);
            }
            assert!(p.single.is_none());
        }
        assert_ne!(click(&mut p, 92, 508, 620), 'f');
    }
    #[test]
    fn captured_sliders_follow_pointer_and_clamp() {
        for w in [300, 410, 560, 960, 1440, 3840] {
            let mut p = Pointer::default();
            let l = Layout::new(w, 540);
            for zone in [Zone::Seek, Zone::Level] {
                if zone == Zone::Level && !l.level {
                    continue;
                }
                let mid = if zone == Zone::Seek {
                    (l.left + l.right) / 2.
                } else {
                    (l.speaker + 28. + l.width - 146.) / 2.
                };
                let x = (mid * l.scale).round() as i32;
                p.mouse(SDL_MOUSEBUTTONDOWN, x, 540 - l.height / 2, 10, w, 540);
                assert_eq!(p.look.drag, Some(zone));
                assert!((p.look.fraction - 0.5).abs() < 0.01);
                p.mouse(SDL_MOUSEMOTION, -4, 22, 20, w, 540);
                assert_eq!(p.look.fraction, 0.);
                p.mouse(SDL_MOUSEMOTION, w + 40, 200, 30, w, 540);
                assert_eq!(p.look.fraction, 1.);
                assert_eq!(
                    p.mouse(SDL_MOUSEBUTTONUP, x, 43, 40, w, 540),
                    if zone == Zone::Seek { 's' } else { 'v' }
                );
                assert!(p.look.drag.is_none());
                assert!((p.look.fraction - 0.5).abs() < 0.01);
            }
        }
    }
    #[test]
    #[ignore = "render the same vector strip as the player to a local BMP"]
    fn panel_samples() {
        for (w, paused, hot, total, vol) in [
            (960, true, Zone::Video, 5340, 78),
            (560, false, Zone::Seek, 278, 100),
            (1440, false, Zone::Level, 10651, 56),
            (320, true, Zone::Mute, 135, 0),
        ] {
            let l = Layout::new(w, 540);
            let h = l.height;
            let mut img = Pixmap::new(w as u32, h as u32).unwrap();
            let elapsed = if total > 3600 { 3723 } else { 125 };
            let view = View {
                w,
                h,
                logical_w: w,
                logical_h: 540,
                paused,
                full: false,
                volume: vol,
                hot,
                elapsed,
                total,
                progress: (4. * w as f32 * elapsed as f32 / total as f32) as i32,
                hover: None,
            };
            view.paint(&mut img, l);
            let filename = std::ffi::CString::new(format!("panel-{w}.bmp")).unwrap();
            unsafe {
                let surface = SDL_CreateRGBSurfaceWithFormatFrom(
                    img.data_mut().as_mut_ptr().cast(),
                    w,
                    h,
                    32,
                    w * 4,
                    SDL_PIXELFORMAT_RGBA32,
                );
                assert!(!surface.is_null());
                assert_eq!(
                    SDL_SaveBMP_RW(
                        surface,
                        SDL_RWFromFile(filename.as_ptr(), c"wb".as_ptr()),
                        1
                    ),
                    0
                );
                SDL_FreeSurface(surface);
            }
        }
    }
    #[test]
    #[ignore = "run separately in a hidden SDL window"]
    fn mouse_clicks_in_sdl() {
        unsafe {
            assert_eq!(init_player(c"click test".as_ptr(), 1), 1);
            SDL_FlushEvents(SDL_FIRSTEVENT, SDL_LASTEVENT);
            let click = |x: i32, y: i32| {
                for kind in [SDL_MOUSEBUTTONDOWN, SDL_MOUSEBUTTONUP] {
                    let mut e: SDL_Event = zeroed();
                    e.button.type_ = kind;
                    e.button.x = x;
                    e.button.y = y;
                    e.button.button = 1;
                    e.button.clicks = 2;
                    assert_eq!(SDL_PushEvent(&mut e), 1);
                }
            };
            let next = || {
                let start = std::time::Instant::now();
                while start.elapsed().as_secs_f32() < 1. {
                    let k = event(40, &mut 0.);
                    if k != 0 && k != 'u' as i32 && k != 'r' as i32 {
                        return char::from_u32(k as u32).unwrap();
                    }
                }
                panic!("no action")
            };
            for _ in 0..2 {
                click(225, 108);
                assert_eq!(next(), ' ');
            }
            click(222, 110);
            click(225, 111);
            assert_eq!(next(), 'f');
            click(270, 508);
            click(270, 508);
            assert_eq!(next(), 's');
            assert_eq!(next(), 's');
            finish();
        }
    }
    #[test]
    #[ignore = "run in isolation with WV_HIDDEN=1, WV_INPUT and a four-second video"]
    fn playback_drag() {
        use std::time::Duration;
        let path = std::path::PathBuf::from(std::env::var_os("WV_INPUT").unwrap());
        let worker = std::thread::spawn(|| unsafe {
            let send = |ms, kind, x, y| {
                std::thread::sleep(Duration::from_millis(ms));
                let mut e: SDL_Event = zeroed();
                e.type_ = kind;
                if kind == SDL_MOUSEMOTION {
                    e.motion.x = x;
                    e.motion.y = y;
                    e.motion.state = 1;
                } else if kind != SDL_QUIT {
                    e.button.button = 1;
                    e.button.x = x;
                    e.button.y = y;
                    // Deliberately wrong click counts must not affect routing.
                    e.button.clicks = 2;
                }
                assert_eq!(SDL_PushEvent(&mut e), 1);
            };
            send(1100, SDL_MOUSEBUTTONDOWN, 220, 508);
            send(130, SDL_MOUSEMOTION, 535, 420);
            send(180, SDL_MOUSEBUTTONUP, 310, 430);
            send(280, SDL_MOUSEBUTTONDOWN, 35, 508);
            send(20, SDL_MOUSEBUTTONUP, 35, 508);
            send(120, SDL_MOUSEBUTTONDOWN, 335, 508);
            send(125, SDL_MOUSEMOTION, 425, 486);
            send(160, SDL_MOUSEBUTTONUP, 455, 420);
            send(180, SDL_MOUSEBUTTONDOWN, 768, 508);
            send(40, SDL_MOUSEMOTION, 793, 400);
            send(60, SDL_MOUSEBUTTONUP, 777, 420);
            send(250, SDL_QUIT, 0, 0);
        });
        let result = unsafe { crate::play(&path) };
        worker.join().unwrap();
        assert_eq!(
            unsafe { SDL_GetWindowFlags(WINDOW) } & SDL_WINDOW_FULLSCREEN,
            0
        );
        let key = PANEL.with(|p| p.borrow_mut().key.take());
        unsafe {
            finish();
        }
        result.unwrap();
        let view = key.unwrap();
        assert!(!view.full && view.paused);
        assert!((view.progress as f64 / (4. * view.w as f64) - 0.68).abs() < 0.04);
        assert_eq!(view.volume, 50);
    }

    #[test]
    #[ignore = "isolated hidden playback with WV_INPUT, dummy sound and injected SDL gestures"]
    fn hover_and_switch() {
        let file = std::path::PathBuf::from(std::env::var_os("WV_INPUT").unwrap());
        let film = std::env::var_os("WV_FILM").is_some();
        let worker = std::thread::spawn(move || unsafe {
            let start = std::time::Instant::now();
            while SDL_WasInit(SDL_INIT_VIDEO) == 0 && start.elapsed().as_secs() < 10 {
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            let send = |ms, key: Option<u8>| {
                std::thread::sleep(std::time::Duration::from_millis(ms));
                let mut e: SDL_Event = zeroed();
                if let Some(k) = key {
                    if k == 0 {
                        e.type_ = SDL_QUIT;
                    } else {
                        e.key.type_ = SDL_KEYDOWN;
                        e.key.keysym.sym = k as _;
                    }
                } else {
                    e.motion.type_ = SDL_MOUSEMOTION;
                    e.motion.x = 324;
                    e.motion.y = 508;
                }
                assert_eq!(SDL_PushEvent(&mut e), 1);
            };
            send(950, Some(b' '));
            if film {
                send(80, Some(b't'));
                send(200, Some(b't'));
                send(200, Some(b't'));
                send(120, Some(b'j'));
            }
            send(50, None);
            send(if film { 18000 } else { 1700 }, Some(0));
        });
        let result = unsafe { crate::play(&file) };
        worker.join().unwrap();
        let ok = PANEL.with(|cell| {
            let panel = cell.borrow();
            let mut ok = false;
            if let Some(image) = panel.popup.thumbs.as_ref().and_then(|p| p.image()) {
                eprintln!(
                    "preview={}x{}, paused={}",
                    image.width(),
                    image.height(),
                    panel.key.as_ref().unwrap().paused
                );
                ok = image.width() > 0 && image.height() > 0 && panel.key.as_ref().unwrap().paused;
            }
            ok
        });
        unsafe {
            finish();
        }
        result.unwrap();
        assert!(ok);
    }
}
