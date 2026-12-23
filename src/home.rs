use super::*;
thread_local! {
    static ART:RefCell<Option<(Surface,Surface)>>=const{RefCell::new(None)};
}
pub(super) fn release() {
    ART.with(|slot| {
        slot.borrow_mut().take();
    });
}
unsafe fn image_at(d: HDC, s: &Surface, x: i32, y: i32, w: i32, h: i32) {
    let (a, b) = s.dims();
    StretchDIBits(
        d,
        x,
        y,
        w,
        h,
        0,
        0,
        a,
        b,
        s.pixels().as_ptr().cast(),
        (&s.frame_info() as *const FrameInfo).cast(),
        DIB_RGB_COLORS,
        SRCCOPY,
    );
}
pub(super) unsafe fn text(
    d: HDC,
    t: &str,
    mut r: RECT,
    px: i32,
    weight: i32,
    color: u32,
    symbol: bool,
) {
    let face = if symbol {
        "Segoe MDL2 Assets"
    } else {
        "Segoe UI"
    };
    let f = CreateFontW(
        -px,
        0,
        0,
        0,
        weight,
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
    SetTextColor(d, color);
    DrawTextW(
        d,
        wide(t).as_ptr(),
        -1,
        &mut r,
        DT_VCENTER | DT_CENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    SelectObject(d, old);
    DeleteObject(f);
}
impl App {
    pub(super) fn is_home(&self) -> bool {
        !self.tools.gallery && self.shown.is_none() && self.pin.is_none() && self.want.is_none()
    }
    pub(super) unsafe fn home(&self, d: HDC, w: i32, h: i32) {
        let u = |x| self.unit(x);
        let cy = h / 2;
        let regular = h >= u(390) && w >= u(344);
        let band = |y, height| RECT {
            left: u(8),
            top: y,
            right: w - u(8),
            bottom: y + height,
        };
        if regular {
            let side = u(96);
            let base = (h * 36 / 100).min(w / 3);
            ART.with(|slot| {
                let mut cache = slot.borrow_mut();
                let (ridge, mark) = cache.get_or_insert_with(|| {
                    (
                        Surface::new(Arc::new(still(shell::ridge())), false),
                        Surface::new(Arc::new(still(logo(side as u32))), false),
                    )
                });
                if mark.dims().0 != side {
                    *mark = Surface::new(Arc::new(still(logo(side as u32))), false);
                }
                let old = SetStretchBltMode(d, HALFTONE);
                image_at(d, ridge, 0, h - base, w, base);
                SetStretchBltMode(d, old);
                image_at(d, mark, (w - side) / 2, cy - u(142), side, side);
            });
            text(
                d,
                "Wanned View",
                band(cy - u(37), u(50)),
                u(35),
                700,
                0xfaf6f3,
                false,
            );
        } else if h >= u(206) {
            text(
                d,
                "Wanned View",
                band(cy - u(49), u(38)),
                u(25),
                700,
                0xfaf6f3,
                false,
            );
        }
        let hint = if self.msg.is_empty() {
            if w < u(405) {
                "Перетащите файл сюда"
            } else {
                "Перетащите сюда файл, папку или архив"
            }
        } else {
            &self.msg
        };
        let y = cy + if regular { u(96) } else { u(48) };
        if y + u(24) <= h {
            text(d, hint, band(y, u(24)), u(15), 400, 0xc8baad, false);
        }
    }
}
