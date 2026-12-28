// Layout is in client pixels. Both GDI and input use these same rectangles.
#[derive(Clone, Copy, Debug)]
pub struct Slot {
    pub id: usize,
    pub text: &'static str,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}
pub fn layout(w: i32, h: i32, dpi: i32, home: bool) -> Vec<Slot> {
    let u = |x: i32| x * dpi / 96;
    let mut slots = Vec::with_capacity(14);
    if w < u(52) || h < u(56) {
        return slots;
    }
    let mut add = |id, text, x, y, w, h| {
        slots.push(Slot {
            id,
            text,
            x,
            y,
            w,
            h,
        })
    };
    if home {
        let cy = h / 2;
        let regular = h >= u(390) && w >= u(344);
        let width = (w - u(24)).min(u(320));
        let x = (w - width) / 2;
        let top = if regular { cy + u(40) } else { cy - u(5) };
        let bh = u(46).min(h - top - u(6));
        if width >= u(268) {
            add(1, "Открыть    Ctrl+O", x, top, width - u(132), bh);
            add(45, "Недавние", x + width - u(122), top, u(122), bh);
        } else {
            add(1, "Открыть", x, top, width, bh)
        }
        if h >= u(170) && w >= u(304) {
            add(238, "Команды   Ctrl+K", w - u(286), u(14), u(166), u(36));
            add(105, "Параметры", w - u(112), u(14), u(100), u(36));
        } else if h >= u(170) {
            add(100, "•••", w - u(48), u(14), u(36), u(36));
        }
        if h >= u(320) && w >= u(400) {
            add(100, "Ещё", u(16), u(14), u(68), u(36));
        }
    } else {
        let ids: &[usize] = if w >= u(706) {
            &[1, 40, 10, 11, 15, 12, 14, 21, 106, 2, 16, 238, 100]
        } else if w >= u(528) {
            &[1, 40, 10, 11, 15, 12, 14, 106, 16, 100]
        } else if w >= u(366) {
            &[1, 10, 11, 15, 12, 14, 100]
        } else if w >= u(208) {
            &[1, 10, 11, 100]
        } else {
            &[100]
        };
        let gap = u(4);
        let bw = u(44).min((w - u(20) + gap) / ids.len() as i32 - gap);
        let mut x = (w - (bw + gap) * ids.len() as i32 + gap) / 2;
        for &id in ids {
            add(id, "", x, h - u(50), bw, u(38));
            x += bw + gap;
        }
    }
    slots
}
pub fn ridge() -> image::RgbaImage {
    ridge_on([17, 20, 25])
}
pub fn ridge_on([r, g, b]: [u8; 3]) -> image::RgbaImage {
    // Blend the top of the sky into the window without tinting the mountains.
    let svg = include_str!("ridge.svg").replacen("#111419", &format!("#{r:02x}{g:02x}{b:02x}"), 1);
    // Keep the sky light on light panels instead of fading through black.
    let svg = if r as u32 * 3 + g as u32 * 6 + b as u32 > 1520 {
        svg.replace("#152636", "#c1d9ef")
            .replace("#205865", "#91bad9")
            .replace("#284557", "#7298bc")
            .replace("#112736", "#3d628f")
            .replace("#437080", "#a1c1df")
            .replace("#173342", "#416995")
            .replace("#152838", "#355881")
            .replace("#0c121d", "#233d66")
            .replace("#0c131d", "#20375a")
    } else {
        svg
    };
    let tree = resvg::usvg::Tree::from_data(svg.as_bytes(), &Default::default()).unwrap();
    let size = tree.size().to_int_size();
    let mut pix = resvg::tiny_skia::Pixmap::new(size.width(), size.height()).unwrap();
    resvg::render(&tree, Default::default(), &mut pix.as_mut());
    image::RgbaImage::from_raw(size.width(), size.height(), pix.take()).unwrap()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn controls_fit() {
        for dpi in [96, 120, 144, 168, 192, 240, 288] {
            for (w, h) in [
                (320, 240),
                (550, 420),
                (800, 480),
                (1024, 768),
                (1536, 864),
                (3840, 2160),
            ] {
                for home in [false, true] {
                    let slots = layout(w, h, dpi, home);
                    assert!(slots.iter().any(|s| s.id == if home { 1 } else { 100 }));
                    for (i, a) in slots.iter().enumerate() {
                        assert!(
                            a.x >= 0
                                && a.y >= 0
                                && a.w > 0
                                && a.h > 0
                                && a.x + a.w <= w
                                && a.y + a.h <= h
                        );
                        for b in &slots[..i] {
                            assert!(
                                a.x + a.w <= b.x
                                    || b.x + b.w <= a.x
                                    || a.y + a.h <= b.y
                                    || b.y + b.h <= a.y
                            );
                        }
                    }
                }
            }
        }
    }
    #[test]
    fn ridge_is_opaque() {
        let img = ridge();
        assert!(img.pixels().all(|p| p[3] == 255));
    }
}
