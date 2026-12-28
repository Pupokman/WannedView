use super::*;
use crate::native::preview::Thumbnails;

#[derive(Default)]
pub(super) struct Popup {
    pub(super) thumbs: Option<Thumbnails>,
    image: Option<Pixmap>,
    texture: *mut SDL_Texture,
    key: Option<Preview>,
}
impl Popup {
    pub(super) unsafe fn release(&mut self) {
        if !self.texture.is_null() {
            SDL_DestroyTexture(self.texture);
            self.texture = null_mut();
        }
    }
    pub(super) unsafe fn draw(
        &mut self,
        w: i32,
        bottom: i32,
        l: Layout,
        x: f64,
        time: f64,
        wide: bool,
        theme: Theme,
    ) {
        let frame = self.thumbs.as_ref().and_then(|t| t.image());
        let scale = w as f32 / l.width;
        let room = bottom as f32 / scale - 16.;
        if room < 29. {
            return;
        }
        let label = if wide { 94. } else { 70. };
        let (fw, fh) = if let Some(f) = frame.filter(|_| room > 75.) {
            let s = ((room - 36.) / f.height() as f32).min(1.);
            (s * f.width() as f32, s * f.height() as f32)
        } else {
            (0., 0.)
        };
        let bw = (fw + 8.).max(label);
        let bh = if fh > 0. { fh + 34. } else { 28. };
        let (pw, ph) = ((bw * scale).round() as u32, (bh * scale).round() as u32);
        if pw < 1 || ph < 1 || pw as i32 >= w || ph as i32 >= bottom {
            return;
        }
        let key = Preview {
            theme,
            scale,
            wide,
            time: time as u32,
            bounds: (bw, bh),
            frame_size: (fw, fh),
            index: self
                .thumbs
                .as_ref()
                .filter(|_| fh > 0.)
                .and_then(|t| t.current),
        };
        let changed = self.key != Some(key);
        if changed {
            let Some(mut img) = Pixmap::new(pw, ph) else {
                return;
            };
            key.paint(&mut img, frame);
            if self
                .image
                .as_ref()
                .is_some_and(|old| old.width() != pw || old.height() != ph)
            {
                self.release();
            }
            self.image = Some(img);
            self.key = Some(key);
        }
        let Some(img) = self.image.as_ref() else {
            return;
        };
        let left = (((l.left + (l.right - l.left) * x as f32) * scale).round() as i32
            - pw as i32 / 2)
            .clamp(0, w - pw as i32);
        let top = (bottom - ph as i32 - (9. * scale).round() as i32).max(0);
        if vulkan_screen_active() {
            SCREEN.with(|s| s.borrow_mut().as_mut().unwrap().tooltip(left, top, img));
        } else {
            let upload = changed || self.texture.is_null();
            if self.texture.is_null() {
                let tex = SDL_CreateTexture(
                    RENDERER,
                    SDL_PIXELFORMAT_RGBA32,
                    SDL_TEXTUREACCESS_STREAMING as _,
                    pw as i32,
                    ph as i32,
                );
                if tex.is_null() {
                    return;
                }
                SDL_SetTextureBlendMode(tex, SDL_BLENDMODE_BLEND);
                self.texture = tex;
            }
            if upload
                && SDL_UpdateTexture(
                    self.texture,
                    null(),
                    img.data().as_ptr().cast(),
                    pw as i32 * 4,
                ) != 0
            {
                self.release();
                return;
            }
            SDL_RenderCopy(
                RENDERER,
                self.texture,
                null(),
                &SDL_Rect {
                    x: left,
                    y: top,
                    w: pw as i32,
                    h: ph as i32,
                },
            );
        }
    }
}

// The preview cache stores the finished tooltip, including its frame and time label.
#[derive(Clone, Copy, PartialEq)]
struct Preview {
    theme: Theme,
    scale: f32,
    wide: bool,
    time: u32,
    bounds: (f32, f32),
    frame_size: (f32, f32),
    index: Option<usize>,
}
impl Preview {
    fn paint(self, img: &mut Pixmap, frame: Option<&Pixmap>) {
        let Self {
            theme,
            scale,
            wide,
            time,
            bounds: (bw, bh),
            frame_size: (fw, fh),
            ..
        } = self;
        let mut outer = PathBuilder::new();
        let r = 9.;
        outer.move_to(r, 1.);
        outer.line_to(bw - r, 1.);
        outer.quad_to(bw - 1., 1., bw - 1., r);
        outer.line_to(bw - 1., bh - r);
        outer.quad_to(bw - 1., bh - 1., bw - r, bh - 1.);
        outer.line_to(r, bh - 1.);
        outer.quad_to(1., bh - 1., 1., bh - r);
        outer.line_to(1., r);
        outer.quad_to(1., 1., r, 1.);
        outer.close();
        let path = outer.finish();
        let mut c = Canvas {
            img,
            theme,
            tr: Transform::from_scale(scale, scale),
        };
        c.path(path.clone(), theme.button, 0.);
        c.path(path, theme.rail, 1.);
        c.tr = Transform::from_row(scale, 0., 0., scale, 0., (bh - 46.) * scale);
        c.clock(bw / 2., time, wide, readable(theme.text, theme.button));
        if let Some(f) = frame.filter(|_| fh > 0.) {
            let tr = Transform::from_row(
                fw * scale / f.width() as f32,
                0.,
                0.,
                fh * scale / f.height() as f32,
                (bw - fw) * scale / 2.,
                4. * scale,
            );
            img.draw_pixmap(
                0,
                0,
                f.as_ref(),
                &tiny_skia::PixmapPaint {
                    quality: tiny_skia::FilterQuality::Bilinear,
                    ..Default::default()
                },
                tr,
                None,
            );
        }
    }
}

#[test]
fn theme_changes_tooltip_without_recoloring_frame() {
    let mut frame = Pixmap::new(80, 48).unwrap();
    frame.fill(Color::from_rgba8(93, 172, 20, 255));
    let first = Preview {
        theme: Theme::default(),
        scale: 1.,
        wide: false,
        time: 65,
        bounds: (88., 82.),
        frame_size: (80., 48.),
        index: Some(65),
    };
    let mut other = first;
    other.theme.button = [253, 187, 109];
    assert!(first != other);
    for preview in [first, other] {
        let mut result = Pixmap::new(88, 82).unwrap();
        preview.paint(&mut result, Some(&frame));
        let center = (28 * 88 + 44) * 4;
        let label = (57 * 88 + 12) * 4;
        assert_eq!(&result.data()[center..center + 4], &frame.data()[..4]);
        assert_eq!(&result.data()[label..label + 3], preview.theme.button);
    }
}
