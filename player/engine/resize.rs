//! DefWindowProc runs a nested loop for SC_SIZE. That would trap the SDL
//! event pump (and the A/V scheduler on the same thread) until mouse-up.
//! Only take over mouse sizing, leaving title bar, Snap and keyboard actions
//! to Windows. WM_SIZE still reaches SDL and the normal render loop.
use super::{SDL_GetVersion, SDL_Window, SDL_version, MIN_CLIENT};
use std::{cell::Cell, mem::zeroed};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::ClientToScreen,
    UI::{
        Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture, VK_ESCAPE},
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

// SDL2's SDL_syswm.h: version, SDL_SYSWM_TYPE, 64-byte platform union.
// Its Windows member starts with an HWND. SDL owns that handle.
#[repr(C)]
struct WmInfo {
    version: SDL_version,
    subsystem: i32,
    data: [usize; 64 / size_of::<usize>()],
}
extern "C" {
    fn SDL_GetWindowWMInfo(window: *mut SDL_Window, info: *mut WmInfo) -> i32;
}
pub(super) unsafe fn attach(window: *mut SDL_Window) {
    let mut info: WmInfo = zeroed();
    SDL_GetVersion(&mut info.version);
    const WINDOWS: i32 = 1;
    if SDL_GetWindowWMInfo(window, &mut info) == 1 && info.subsystem == WINDOWS {
        let hwnd = HWND(info.data[0] as _);
        if !SetWindowSubclass(hwnd, Some(procedure), 1, 0).as_bool() {
            eprintln!("Could not install the Windows resize handler");
        } else {
            crate::theme::listen(hwnd);
        }
    }
}

#[derive(Clone, Copy)]
struct Drag {
    edge: u32,
    origin: POINT,
    start: RECT,
    min: (i32, i32),
    max: (i32, i32),
}
// One SDL window per playback thread. Copy out before any window call:
// SetWindowPos and ReleaseCapture synchronously dispatch more messages.
thread_local! {
    static DRAG: Cell<Option<Drag>> = const { Cell::new(None) };
}

fn point(value: LPARAM) -> POINT {
    POINT {
        x: value.0 as i16 as i32,
        y: (value.0 >> 16) as i16 as i32,
    }
}
impl Drag {
    unsafe fn start(hwnd: HWND, edge: u32, origin: POINT) -> Option<Self> {
        if IsZoomed(hwnd).as_bool() || GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_THICKFRAME.0 == 0
        {
            return None;
        }
        let (mut start, mut client) = (RECT::default(), RECT::default());
        GetWindowRect(hwnd, &mut start).ok()?;
        GetClientRect(hwnd, &mut client).ok()?;
        let min = (
            MIN_CLIENT.0 + start.right - start.left - client.right,
            MIN_CLIENT.1 + start.bottom - start.top - client.bottom,
        );
        let max = (
            GetSystemMetrics(SM_CXMAXTRACK).max(min.0),
            GetSystemMetrics(SM_CYMAXTRACK).max(min.1),
        );
        SetCapture(hwnd);
        (GetCapture() == hwnd).then_some(Self {
            edge,
            origin,
            start,
            min,
            max,
        })
    }
    fn target(self, p: POINT) -> RECT {
        let dx = p.x - self.origin.x;
        let dy = p.y - self.origin.y;
        let mut r = self.start;
        match self.edge {
            HTLEFT | HTTOPLEFT | HTBOTTOMLEFT => {
                r.left = (r.left + dx).clamp(r.right - self.max.0, r.right - self.min.0);
            }
            HTRIGHT | HTTOPRIGHT | HTBOTTOMRIGHT => {
                r.right = (r.right + dx).clamp(r.left + self.min.0, r.left + self.max.0);
            }
            _ => {}
        }
        match self.edge {
            HTTOP | HTTOPLEFT | HTTOPRIGHT => {
                r.top = (r.top + dy).clamp(r.bottom - self.max.1, r.bottom - self.min.1);
            }
            HTBOTTOM | HTBOTTOMLEFT | HTBOTTOMRIGHT => {
                r.bottom = (r.bottom + dy).clamp(r.top + self.min.1, r.top + self.max.1);
            }
            _ => {}
        }
        r
    }
}

unsafe fn apply(hwnd: HWND, r: RECT) {
    let mut current = RECT::default();
    if GetWindowRect(hwnd, &mut current).is_ok() && current != r {
        let _ = SetWindowPos(
            hwnd,
            None,
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}
unsafe fn stop(hwnd: HWND) {
    DRAG.set(None);
    if GetCapture() == hwnd {
        let _ = ReleaseCapture();
    }
}

unsafe extern "system" fn procedure(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    if msg == crate::theme::CHANGED {
        if crate::theme::receive(w.0, l.0) {
            crate::theme::title(hwnd);
            // Let the regular presentation loop redraw, including on pause.
            use crate::ffi::*;
            let mut event: SDL_Event = zeroed();
            event.window.type_ = SDL_WINDOWEVENT;
            event.window.event = SDL_WINDOWEVENT_EXPOSED as u8;
            event.window.windowID = SDL_GetWindowID(super::WINDOW);
            SDL_PushEvent(&mut event);
        }
        return LRESULT(0);
    }
    let edge = w.0 as u32;
    if msg == WM_NCLBUTTONDOWN && (HTLEFT..=HTBOTTOMRIGHT).contains(&edge) {
        if let Some(drag) = Drag::start(hwnd, edge, point(l)) {
            DRAG.set(Some(drag));
            return LRESULT(0);
        }
    }
    if let Some(drag) = DRAG.get() {
        match msg {
            WM_MOUSEMOVE | WM_LBUTTONUP | WM_NCLBUTTONUP => {
                let mut pos = point(l);
                if msg == WM_NCLBUTTONUP || ClientToScreen(hwnd, &mut pos).as_bool() {
                    apply(hwnd, drag.target(pos));
                }
                if msg != WM_MOUSEMOVE {
                    stop(hwnd);
                }
                return LRESULT(0);
            }
            WM_KEYDOWN if w.0 == VK_ESCAPE.0 as usize => {
                stop(hwnd);
                apply(hwnd, drag.start);
                return LRESULT(0);
            }
            WM_CAPTURECHANGED => DRAG.set(None),
            WM_CANCELMODE | WM_KILLFOCUS | WM_NCDESTROY => stop(hwnd),
            _ => {}
        }
    }
    if msg == WM_NCDESTROY {
        crate::theme::unlisten(hwnd);
        let _ = RemoveWindowSubclass(hwnd, Some(procedure), id);
    }
    DefSubclassProc(hwnd, msg, w, l)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_edges_keep_the_opposite_side_fixed() {
        let r = RECT {
            left: -1100,
            top: -215,
            right: -200,
            bottom: 400,
        };
        let origin = point(LPARAM(((-215i32 << 16) | (-1100i32 & 65535)) as isize));
        assert_eq!((origin.x, origin.y), (r.left, r.top));
        for (e, dl, dt, dr, db) in [
            (HTLEFT, 40, 0, 0, 0),
            (HTRIGHT, 0, 0, 40, 0),
            (HTTOP, 0, 30, 0, 0),
            (HTBOTTOM, 0, 0, 0, 30),
            (HTTOPLEFT, 40, 30, 0, 0),
            (HTTOPRIGHT, 0, 30, 40, 0),
            (HTBOTTOMLEFT, 40, 0, 0, 30),
            (HTBOTTOMRIGHT, 0, 0, 40, 30),
        ] {
            let drag = Drag {
                edge: e,
                start: r,
                origin,
                min: (316, 151),
                max: (4000, 2600),
            };
            let moved = drag.target(POINT {
                x: origin.x + 40,
                y: origin.y + 30,
            });
            assert_eq!(
                (
                    moved.left - r.left,
                    moved.top - r.top,
                    moved.right - r.right,
                    moved.bottom - r.bottom
                ),
                (dl, dt, dr, db)
            );
            for d in [6000, -6000] {
                let clipped = drag.target(POINT {
                    x: origin.x + d,
                    y: origin.y + d,
                });
                assert!((316..=4000).contains(&(clipped.right - clipped.left)));
                assert!((151..=2600).contains(&(clipped.bottom - clipped.top)));
            }
        }
    }
}
