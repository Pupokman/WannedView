//! Pick the initial client rectangle once, before either renderer is created.
use super::*;

#[derive(Clone, Copy)]
pub(super) enum Opening {
    Music,
    Video { height: i32, aspect: f64 },
    // Keep the user's current geometry if Vulkan hands off to SDL.
    Existing(SDL_Rect),
}

#[derive(Clone, Copy)]
struct Desktop {
    display: SDL_Rect,
    work: SDL_Rect,
}

impl Desktop {
    unsafe fn at_pointer() -> Option<Self> {
        let mut p = SDL_Point { x: 0, y: 0 };
        SDL_GetGlobalMouseState(&mut p.x, &mut p.y);
        let index = SDL_GetPointDisplayIndex(&p).max(0);
        let mut display: SDL_Rect = zeroed();
        if SDL_GetDisplayBounds(index, &mut display) != 0 || display.w <= 0 || display.h <= 0 {
            return None;
        }
        let mut work: SDL_Rect = zeroed();
        if SDL_GetDisplayUsableBounds(index, &mut work) != 0 || work.w <= 0 || work.h <= 0 {
            work = display;
        }
        Some(Self { display, work })
    }

    fn video(self, height: i32, aspect: f64, borders: [i32; 4]) -> SDL_Rect {
        let [top, left, bottom, right] = borders;
        let width = (self.work.w - left - right).max(1);
        let space = (self.work.h - top - bottom).max(1);
        // Use display aspect (including anamorphic pixels). Keep natural size
        // in the middle of the range, enlarge tiny clips and leave room for
        // the rest of the desktop when opening large ones.
        let fit = (self.display.w as f64 / aspect).min(self.display.h as f64);
        let h = (height as f64)
            .clamp(fit * 0.4, fit * 0.8)
            .min(width as f64 / aspect)
            .min(space as f64);
        let w = ((h * aspect).round() as i32).max(MIN_CLIENT.0).min(width);
        let h = (h.round() as i32).max(MIN_CLIENT.1).min(space);
        SDL_Rect {
            x: self.work.x + left + (width - w) / 2,
            y: self.work.y + top + (space - h) / 2,
            w,
            h,
        }
    }
}

pub(super) unsafe fn current() -> SDL_Rect {
    let mut r: SDL_Rect = zeroed();
    SDL_GetWindowPosition(WINDOW, &mut r.x, &mut r.y);
    SDL_GetWindowSize(WINDOW, &mut r.w, &mut r.h);
    r
}

impl Opening {
    pub(super) unsafe fn create(self, name: *const c_char, ten: bool) -> *mut SDL_Window {
        let center = SDL_WINDOWPOS_CENTERED_MASK as i32;
        let centered = |w, h| SDL_Rect {
            x: center,
            y: center,
            w,
            h,
        };
        let mut placement = None;
        let r = match self {
            Self::Music => centered(560, 204),
            Self::Existing(r) => r,
            Self::Video { height, aspect } => match Desktop::at_pointer() {
                Some(desktop) => {
                    placement = Some((desktop, height, aspect));
                    desktop.video(height, aspect, [0; 4])
                }
                None => centered(960, 540),
            },
        };
        let flags = SDL_WINDOW_HIDDEN
            | SDL_WINDOW_RESIZABLE
            | SDL_WINDOW_ALLOW_HIGHDPI
            | if ten { SDL_WINDOW_VULKAN } else { 0 };
        let win = SDL_CreateWindow(name, r.x, r.y, r.w, r.h, flags);
        if !win.is_null() {
            if let Some((desktop, height, aspect)) = placement {
                // The title bar and resize borders depend on the monitor DPI.
                let (mut top, mut left, mut bottom, mut right) = (0, 0, 0, 0);
                if SDL_GetWindowBordersSize(win, &mut top, &mut left, &mut bottom, &mut right) == 0
                {
                    let area = desktop.video(height, aspect, [top, left, bottom, right]);
                    if (area.w, area.h) != (r.w, r.h) {
                        SDL_SetWindowSize(win, area.w, area.h);
                    }
                    SDL_SetWindowPosition(win, area.x, area.y);
                }
            }
        }
        win
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: Desktop = Desktop {
        display: SDL_Rect {
            x: 0,
            y: 0,
            w: 2560,
            h: 1440,
        },
        work: SDL_Rect {
            x: 0,
            y: 0,
            w: 2560,
            h: 1384,
        },
    };
    const FRAME: [i32; 4] = [32, 8, 8, 8];

    #[test]
    fn native_size_and_display_aspect() {
        for (height, aspect, width) in [
            (1080, 16. / 9., 1920),
            (720, 16. / 9., 1280),
            (576, 16. / 9., 1024),
            (900, 4. / 3., 1200),
        ] {
            let r = MAIN.video(height, aspect, FRAME);
            assert_eq!((r.w, r.h), (width, height));
            assert_eq!(2 * r.x + r.w, 2560);
            assert_eq!(2 * r.y + r.h - 32 + 8, 1384);
        }
    }

    #[test]
    fn small_and_oversized_clips() {
        for (height, w, h) in [(180, 1024, 576), (2160, 2048, 1152), (4320, 2048, 1152)] {
            let r = MAIN.video(height, 16. / 9., FRAME);
            assert_eq!((r.w, r.h), (w, h));
        }
        let r = MAIN.video(1920, 9. / 16., FRAME);
        assert_eq!((r.w, r.h), (648, 1152));
    }

    #[test]
    fn portrait_monitor_with_negative_origin_and_docked_panels() {
        let mut other = Desktop {
            display: SDL_Rect {
                x: -1440,
                y: -541,
                w: 1440,
                h: 2560,
            },
            work: SDL_Rect {
                x: -1440,
                y: -541,
                w: 1440,
                h: 2504,
            },
        };
        let r = other.video(1080, 16. / 9., FRAME);
        assert_eq!((r.x, r.y, r.w, r.h), (-1296, 399, 1152, 648));
        let r = other.video(1920, 9. / 16., FRAME);
        assert_eq!((r.w, r.h), (1080, 1920));
        other.work = SDL_Rect {
            x: -930,
            y: -100,
            w: 900,
            h: 1100,
        };
        for aspect in [4. / 3., 9. / 16., 16. / 9., 2.39] {
            let r = other.video(4320, aspect, FRAME);
            assert!(r.x - 8 >= -930 && r.y - 32 >= -100);
            assert!(r.x + r.w + 8 <= -30 && r.y + r.h + 8 <= 1000);
            assert!((r.w as f64 - r.h as f64 * aspect).abs() <= 1.5);
        }
    }
}
