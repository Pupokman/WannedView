use super::*;
#[derive(Default)]
pub(super) struct Palette {
    pub active: bool,
    query: String,
    found: Vec<usize>,
    selected: usize,
}
impl Palette {
    fn search(&mut self) {
        self.found = commands(&self.query);
        self.selected = 0;
    }
    pub fn open(&mut self) {
        self.active = true;
        self.query.clear();
        self.search()
    }
}
impl App {
    fn layout(&self) -> (i32, i32, i32, i32, usize) {
        let (w, h) = self.size();
        let width = self.unit(620).min((w - 20).max(1));
        let row = self.unit(43).max(1);
        let count = ((h / row - 2).clamp(1, 9) as usize).min(self.palette.found.len().max(1));
        (
            (w - width) / 2,
            ((h - (count as i32 + 1) * row) / 4).max(0),
            width,
            row,
            count,
        )
    }
    pub(super) unsafe fn palette_event(&mut self, m: u32, w: usize, l: isize) -> bool {
        if !self.palette.active {
            return false;
        }
        let (x, y, width, step, n) = self.layout();
        let (mx, my) = point(l);
        let p = &mut self.palette;
        let mut pick = false;
        match m {
            WM_CHAR => {
                if let Some(c) = char::from_u32(w as u32).filter(|c| !c.is_control()) {
                    if p.query.len() < 128 {
                        p.query.push(c);
                        p.search()
                    }
                }
            }
            WM_KEYDOWN => match w {
                27 => p.active = false,
                8 => {
                    p.query.pop();
                    p.search()
                }
                13 => pick = true,
                38 => p.selected = p.selected.saturating_sub(1),
                40 => p.selected += 1,
                33 => p.selected = p.selected.saturating_sub(n),
                34 => p.selected += n,
                36 => p.selected = 0,
                35 => p.selected = p.found.len(),
                _ => {}
            },
            WM_MOUSEWHEEL => {
                if (w >> 16) as i16 > 0 {
                    p.selected = p.selected.saturating_sub(1)
                } else {
                    p.selected += 1
                }
            }
            WM_LBUTTONDOWN => {
                if mx >= x && mx < x + width && my >= y + step && my < y + (n as i32 + 1) * step {
                    let i = p.selected / n * n + ((my - y) / step - 1) as usize;
                    if i < p.found.len() {
                        p.selected = i;
                        pick = true
                    }
                } else if my < y || my >= y + (n as i32 + 1) * step || mx < x || mx >= x + width {
                    p.active = false
                }
            }
            WM_MOUSEMOVE | WM_LBUTTONDBLCLK => return true,
            WM_RBUTTONUP => p.active = false,
            _ => return false,
        }
        self.redraw = true;
        p.selected = p.selected.min(p.found.len().saturating_sub(1));
        if pick {
            if let Some(i) = p.found.get(p.selected) {
                let id = COMMANDS[*i].1;
                p.active = false;
                if matches!(id, 100..=107) && self.full.is_some() {
                    self.command(16)
                }
                if matches!(id, 100..=107) {
                    self.tools.hidden = false;
                }
                self.command(id)
            }
        }
        true
    }
    pub(super) unsafe fn draw_palette(&self, d: HDC) {
        let p = &self.palette;
        if !p.active {
            return;
        }
        let colors = theme::current();
        let text = bgr(readable(colors.text, colors.panel));
        let muted = bgr(colors.muted());
        let (x, y, width, step, n) = self.layout();
        let edge = x + width;
        let pad = self.unit(14);
        let draw = |text: &str, l, r, t, color, extra| {
            SetTextColor(d, color);
            DrawTextW(
                d,
                wide(text).as_ptr(),
                -1,
                &mut RECT {
                    left: l,
                    top: t,
                    right: r,
                    bottom: t + step,
                },
                DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX | DT_VCENTER | extra,
            );
        };
        let border = mix(colors.panel, colors.text, 18);
        for (inset, fill) in [(4, border), (3, colors.panel)] {
            bar::boxfill(
                d,
                x - inset,
                y - inset,
                edge + inset,
                y + step * (n as i32 + 1) + inset,
                bgr(fill),
                20,
            );
        }
        let s = if p.query.is_empty() {
            "Найти команду…"
        } else {
            &p.query
        };
        draw(s, x + pad, edge - self.unit(100), y, text, 0);
        draw(
            &format!(
                "{} / {}",
                (p.selected + 1).min(p.found.len()),
                p.found.len()
            ),
            x,
            edge - pad,
            y,
            muted,
            DT_RIGHT,
        );
        if p.found.is_empty() {
            draw("Нет совпадений", x + pad, edge, y + step, muted, 0)
        }
        let start = p.selected / n * n;
        for (j, idx) in p.found.iter().skip(start).take(n).enumerate() {
            let t = y + step * (1 + j as i32);
            let on = j + start == p.selected;
            if on {
                bar::boxfill(d, x, t, edge, t + step, bgr(colors.button), 8);
                bar::boxfill(
                    d,
                    x + 2,
                    t + self.unit(7),
                    x + self.unit(5),
                    t + step - self.unit(7),
                    bgr(colors.accent),
                    3,
                );
            }
            let (en, _, ru) = COMMANDS[*idx];
            draw(
                ru,
                x + pad,
                x + width * 55 / 100,
                t,
                if on {
                    bgr(readable(colors.accent, colors.button))
                } else {
                    text
                },
                0,
            );
            let hint = if on {
                bgr(readable(colors.text, colors.button))
            } else {
                muted
            };
            draw(en, x + width * 55 / 100, edge - pad, t, hint, DT_RIGHT);
        }
    }
}
