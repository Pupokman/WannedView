// Off-screen layout proof. Windows uses Segoe UI with native ClearType.
use image::{
    imageops::{overlay, resize, FilterType},
    Rgba, RgbaImage,
};
use std::fmt::Write;
use wannedview::{logo, shell};
fn main() {
    let (w, h) = (1040, 640);
    let cy = h / 2;
    let mut frame = RgbaImage::from_pixel(w, h, Rgba([17, 20, 25, 255]));
    let base = (h * 36 / 100).min(w / 3);
    overlay(
        &mut frame,
        &resize(&shell::ridge(), w, base, FilterType::Lanczos3),
        0,
        (h - base).into(),
    );
    overlay(
        &mut frame,
        &logo(96),
        ((w - 96) / 2).into(),
        (cy - 142).into(),
    );
    let mut s = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}"><g font-family="DejaVu Sans" text-anchor="middle" font-size="15" xml:space="preserve">"#
    );
    write!(s,r##"<text x="520" y="320" fill="#f3f6fa" font-size="35" font-weight="700">Wanned View</text><text x="520" y="433" fill="#adbac8">Перетащите сюда файл, папку или архив</text>"##).unwrap();
    for b in shell::layout(w as _, h as _, 96, true) {
        let color = match b.id {
            1 => "#51e2cf",
            45 => "#272e36",
            _ => "none",
        };
        let (fg, weight) = if b.id == 1 {
            ("#0b1920", 600)
        } else {
            ("#dce6ee", 400)
        };
        write!(s,r#"<rect x="{}" y="{}" width="{}" height="{}" fill="{color}" rx="11"/><text x="{}" y="{}" fill="{fg}" font-weight="{weight}">{}</text>"#,b.x+1,b.y+1,b.w-2,b.h-2,b.x+b.w/2,b.y+b.h/2+5,b.text).unwrap();
    }
    s.push_str("</g></svg>");
    let mut opts = resvg::usvg::Options::default();
    opts.fontdb_mut().load_system_fonts();
    let tree = resvg::usvg::Tree::from_str(&s, &opts).unwrap();
    let mut pix = resvg::tiny_skia::Pixmap::new(w, h).unwrap();
    resvg::render(&tree, Default::default(), &mut pix.as_mut());
    for (p, q) in frame.pixels_mut().zip(pix.pixels()) {
        let k = 255 - q.alpha() as u32;
        for (x, y) in p.0.iter_mut().zip([q.red(), q.green(), q.blue()]) {
            *x = (*x as u32 * k / 255 + y as u32).min(255) as u8;
        }
    }
    frame.save(std::env::args_os().nth(1).unwrap()).unwrap();
}
