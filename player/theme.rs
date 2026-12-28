//! Colors shared by the viewer and both video renderers. All internal colors
//! use RGB byte order. Convert only at a native drawing boundary.
#![allow(dead_code)]
use std::{cell::Cell, fs, io, path::PathBuf};
pub type Rgb = [u8; 3];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Theme {
    pub accent: Rgb,
    pub panel: Rgb,
    pub button: Rgb,
    pub text: Rgb,
    pub rail: Rgb,
    pub progress: Rgb,
    pub hover: Rgb,
}
const KEYS: [&str; 7] = [
    "accent", "panel", "button", "text", "rail", "progress", "hover",
];
pub const fn rgb(n: u32) -> Rgb {
    [(n >> 16) as u8, (n >> 8) as u8, n as u8]
}
pub fn bgr([r, g, b]: Rgb) -> u32 {
    u32::from_le_bytes([r, g, b, 0])
}
pub fn mix(a: Rgb, b: Rgb, percent_b: u8) -> Rgb {
    let k = percent_b.min(100) as u32;
    std::array::from_fn(|i| ((a[i] as u32 * (100 - k) + b[i] as u32 * k + 50) / 100) as u8)
}
fn luminance(c: Rgb) -> f32 {
    static LINEAR: std::sync::LazyLock<[f32; 256]> = std::sync::LazyLock::new(|| {
        std::array::from_fn(|i| {
            let v = i as f32 / 255.;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        })
    });
    let [r, g, b] = c.map(|v| LINEAR[v as usize]);
    0.2126 * r + 0.7152 * g + 0.0722 * b
}
fn ratio(a: Rgb, b: Rgb) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}
pub fn contrast_ink(bg: Rgb) -> Rgb {
    if luminance(bg) > 0.179 {
        [8, 14, 22]
    } else {
        [255, 255, 255]
    }
}
pub fn readable(fg: Rgb, bg: Rgb) -> Rgb {
    if ratio(fg, bg) >= 3. {
        fg
    } else {
        contrast_ink(bg)
    }
}
impl Theme {
    const fn from_hex(n: [u32; 7]) -> Self {
        Self {
            accent: rgb(n[0]),
            panel: rgb(n[1]),
            button: rgb(n[2]),
            text: rgb(n[3]),
            rail: rgb(n[4]),
            progress: rgb(n[5]),
            hover: rgb(n[6]),
        }
    }
    pub fn colors(self) -> [Rgb; 7] {
        [
            self.accent,
            self.panel,
            self.button,
            self.text,
            self.rail,
            self.progress,
            self.hover,
        ]
    }
    pub fn set(&mut self, i: usize, c: Rgb) {
        match i {
            0 => self.accent = c,
            1 => self.panel = c,
            2 => self.button = c,
            3 => self.text = c,
            4 => self.rail = c,
            5 => self.progress = c,
            6 => self.hover = c,
            _ => {}
        }
    }
    pub fn on_accent(self) -> Rgb {
        contrast_ink(self.accent)
    }
    pub fn muted(self) -> Rgb {
        readable(mix(self.panel, self.text, 70), self.panel)
    }
    fn serialize(self) -> String {
        KEYS.into_iter()
            .zip(self.colors())
            .map(|(key, c)| format!("{key}={}\n", hex(c)))
            .collect()
    }
    fn parse(s: &str) -> Option<Self> {
        let mut theme = Self::default();
        let mut present = 0u8;
        for line in s.lines().filter(|s| !s.trim().is_empty()) {
            let (k, v) = line.split_once('=')?;
            if let Some(i) = KEYS.iter().position(|key| *key == k.trim()) {
                theme.set(i, parse_hex(v)?);
                present |= 1 << i;
            }
        }
        (present == 127).then_some(theme)
    }
}
pub fn hex([r, g, b]: Rgb) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}
pub fn parse_hex(s: &str) -> Option<Rgb> {
    let s = s.trim();
    let s = s.strip_prefix('#').unwrap_or(s);
    if s.len() != 6 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(s, 16).ok().map(rgb)
}
// Play, panel, secondary button, text, rail, progress, hover.
pub const PRESETS: [(&str, &str, Theme); 6] = [
    (
        "Мята",
        "Mint",
        Theme::from_hex([
            0x58e7d0, 0x141a25, 0x272e36, 0xf4f8ff, 0x3d495e, 0x58e7d0, 0x8afae6,
        ]),
    ),
    (
        "Океан",
        "Ocean",
        Theme::from_hex([
            0x58abff, 0x0c1524, 0x1c324b, 0xeaf3ff, 0x364d68, 0x4ba6fc, 0x99d9ff,
        ]),
    ),
    (
        "Ирис",
        "Iris",
        Theme::from_hex([
            0xb99bff, 0x191624, 0x332b48, 0xf7f2ff, 0x524769, 0xb28dff, 0xdec9ff,
        ]),
    ),
    (
        "Янтарь",
        "Amber",
        Theme::from_hex([
            0xffc067, 0x1e1916, 0x3a3027, 0xfff5e9, 0x604e3e, 0xffa847, 0xffdca1,
        ]),
    ),
    (
        "Коралл",
        "Coral",
        Theme::from_hex([
            0xff808a, 0x21161b, 0x432933, 0xfff0f0, 0x67414e, 0xff6f83, 0xffb7bb,
        ]),
    ),
    (
        "Снег",
        "Snow",
        Theme::from_hex([
            0x2255c7, 0xeff3fb, 0xdce4f3, 0x15243c, 0xb2bfd8, 0x2661d7, 0x1644ae,
        ]),
    ),
];
impl Default for Theme {
    fn default() -> Self {
        PRESETS[0].2
    }
}

pub fn app_dir() -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_default();
    let mut dir = exe.parent().unwrap_or(std::path::Path::new(".")).to_owned();
    if exe
        .file_stem()
        .is_some_and(|s| s.eq_ignore_ascii_case("wannedmedia"))
        && dir
            .file_name()
            .is_some_and(|s| s.eq_ignore_ascii_case("Media"))
    {
        dir.pop();
    }
    dir
}
pub fn profile() -> PathBuf {
    let local =
        PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("WVStandalone7");
    match fs::read_to_string(local.join("location"))
        .unwrap_or_default()
        .trim()
    {
        "portable" => app_dir().join("Profile"),
        "roaming" => {
            PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("WVStandalone7")
        }
        _ => local,
    }
}
pub fn english() -> bool {
    fs::read_to_string(profile().join("lang")).is_ok_and(|s| s.trim() == "en")
}
pub fn load() -> Theme {
    fs::read_to_string(profile().join("theme.ini"))
        .ok()
        .and_then(|s| Theme::parse(&s))
        .unwrap_or_default()
}
pub fn save(t: Theme) -> io::Result<()> {
    let dir = profile();
    fs::create_dir_all(&dir)?;
    let tmp = dir.join(format!("theme.{}.tmp", std::process::id()));
    fs::write(&tmp, t.serialize())?;
    let result = fs::rename(&tmp, dir.join("theme.ini"));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}
thread_local! {
    static LIVE: Cell<Theme> = Cell::new(load());
}
pub fn current() -> Theme {
    LIVE.get()
}

#[cfg(windows)]
mod windows_ui {
    use super::*;
    use windows::{
        core::{w, BOOL},
        Win32::{
            Foundation::{HANDLE, HWND, LPARAM, WPARAM},
            UI::WindowsAndMessaging::*,
        },
    };
    // Only the viewer and player opt in. Messages carry plain RGB values,
    // never pointers, paths or commands. A preview does not touch the profile.
    pub const CHANGED: u32 = WM_APP + 0x576;
    const MARKER: windows::core::PCWSTR = w!("WannedView.Theme.8");
    pub unsafe fn title(hwnd: HWND) {
        use windows::Win32::Graphics::Dwm::*;
        let t = current();
        for (attribute, value) in [
            (
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                u32::from(contrast_ink(t.panel)[0] >= 128),
            ),
            (DWMWA_CAPTION_COLOR, bgr(t.panel)),
            (DWMWA_TEXT_COLOR, bgr(readable(t.text, t.panel))),
        ] {
            let _ = DwmSetWindowAttribute(hwnd, attribute, (&value as *const u32).cast(), 4);
        }
    }
    pub unsafe fn listen(hwnd: HWND) {
        title(hwnd);
        let _ = SetPropW(hwnd, MARKER, Some(HANDLE(1usize as _)));
    }
    pub unsafe fn unlisten(hwnd: HWND) {
        let _ = RemovePropW(hwnd, MARKER);
    }
    thread_local! {static NEXT: Cell<Theme> = Cell::new(Theme::default());}
    pub fn receive(slot: usize, c: isize) -> bool {
        if slot >= 7 {
            return false;
        }
        let mut next = NEXT.get();
        next.set(slot, rgb(c as u32));
        NEXT.set(next);
        slot == 6 && LIVE.replace(next) != next
    }
    pub fn preview(theme: Theme) {
        unsafe extern "system" fn each(hwnd: HWND, data: LPARAM) -> BOOL {
            if !GetPropW(hwnd, MARKER).is_invalid() {
                let theme = *(data.0 as *const Theme);
                for (slot, [r, g, b]) in theme.colors().into_iter().enumerate() {
                    let n = u32::from_be_bytes([0, r, g, b]);
                    let _ = PostMessageW(Some(hwnd), CHANGED, WPARAM(slot), LPARAM(n as isize));
                }
            }
            BOOL(1)
        }
        // EnumWindows invokes each callback synchronously within this call.
        unsafe {
            let _ = EnumWindows(Some(each), LPARAM(&theme as *const Theme as isize));
        }
    }
    pub fn edit() -> io::Result<()> {
        let exe = std::env::current_exe()?;
        let viewer = if exe
            .file_stem()
            .is_some_and(|s| s.eq_ignore_ascii_case("wannedmedia"))
        {
            app_dir().join("WannedView7.exe")
        } else {
            exe
        };
        std::process::Command::new(viewer)
            .arg("--interface-colors")
            .spawn()
            .map(|_| ())
    }
}
#[cfg(windows)]
pub use windows_ui::*;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trip() {
        for (_, _, mut t) in PRESETS {
            for i in 0..7 {
                t.set(i, [i as u8, 0xea, 0x7f]);
                assert_eq!(Theme::parse(&t.serialize()), Some(t));
            }
        }
        assert_eq!(Theme::parse("accent=#fafa00"), None);
        assert_eq!(parse_hex("  #01AbF0 "), Some([1, 171, 240]));
        assert_eq!(parse_hex("#xy0000"), None);
        assert_eq!(parse_hex("+12345"), None);
        assert_eq!(bgr(rgb(0x123456)), 0x563412);
    }
    #[test]
    fn legibility() {
        for (_, _, t) in PRESETS {
            assert!(ratio(t.panel, t.text) >= 4.5 && ratio(t.button, t.text) >= 4.5);
            assert!(ratio(t.accent, t.on_accent()) >= 4.);
            assert!(ratio(t.panel, t.muted()) >= 3.);
        }
        for v in 0..=255 {
            let c = [v; 3];
            assert!(ratio(c, readable(c, c)) >= 3.);
        }
    }
}
