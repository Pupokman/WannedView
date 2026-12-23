use super::*;
use resvg::{
    tiny_skia::PathSegment,
    usvg::{self, FillRule, Node, Paint},
};
use std::fmt::Write;
fn brush(p: &Paint, a: f32) -> Res<String> {
    let Paint::Color(c) = p else {
        return Err("Для AXAML нужны сплошные цвета без градиента и узора".into());
    };
    Ok(format!(
        "#{:02X}{:02X}{:02X}{:02X}",
        (a * 255.).round() as u8,
        c.red,
        c.green,
        c.blue
    ))
}
fn group(g: &usvg::Group, s: &mut String, alpha: f32) -> Res<()> {
    if g.clip_path().is_some() || g.mask().is_some() || !g.filters().is_empty() {
        return Err("Маски и фильтры нельзя перенести в AXAML".into());
    }
    let a = alpha * g.opacity().get();
    for node in g.children() {
        match node {
            Node::Group(n) => group(n, s, a)?,
            Node::Path(p) if p.is_visible() => {
                let m = p.abs_transform();
                write!(s,"<DrawingGroup><DrawingGroup.Transform><MatrixTransform Matrix=\"{},{},{},{},{},{}\"/></DrawingGroup.Transform><GeometryDrawing Geometry=\"",m.sx,m.ky,m.kx,m.sy,m.tx,m.ty)?;
                if p.fill().is_some_and(|f| f.rule() == FillRule::NonZero) {
                    s.push_str("F1 ")
                }
                for seg in p.data().segments() {
                    match seg {
                        PathSegment::MoveTo(v) => write!(s, "M{} {} ", v.x, v.y)?,
                        PathSegment::LineTo(v) => write!(s, "L{} {} ", v.x, v.y)?,
                        PathSegment::QuadTo(v, w) => {
                            write!(s, "Q{} {} {} {} ", v.x, v.y, w.x, w.y)?
                        }
                        PathSegment::CubicTo(v, w, z) => {
                            write!(s, "C{} {} {} {} {} {} ", v.x, v.y, w.x, w.y, z.x, z.y)?
                        }
                        PathSegment::Close => s.push_str("Z "),
                    }
                }
                s.push('"');
                if let Some(f) = p.fill() {
                    write!(s, " Brush=\"{}\"", brush(f.paint(), a * f.opacity().get())?)?
                }
                s.push('>');
                if let Some(f) = p.stroke() {
                    write!(s,"<GeometryDrawing.Pen><Pen Brush=\"{}\" Thickness=\"{}\"/></GeometryDrawing.Pen>",brush(f.paint(),a*f.opacity().get())?,f.width().get())?
                }
                s.push_str("</GeometryDrawing></DrawingGroup>\n")
            }
            Node::Path(_) => {}
            _ => return Err("Сначала преобразуйте текст и растровые вставки в контуры".into()),
        }
    }
    Ok(())
}
pub fn axaml(data: &[u8]) -> Res<String> {
    let tree = usvg::Tree::from_data(data, &usvg::Options::default())?;
    let mut s=format!("<DrawingImage xmlns=\"https://github.com/avaloniaui\" Viewbox=\"0 0 {} {}\"><DrawingImage.Drawing><DrawingGroup>\n",tree.size().width(),tree.size().height());
    group(tree.root(), &mut s, 1.)?;
    if !s.contains("GeometryDrawing") {
        return Err("Нет контуров SVG".into());
    }
    s.push_str("</DrawingGroup></DrawingImage.Drawing></DrawingImage>");
    Ok(s)
}
#[test]
fn vector() {
    let s=axaml(br#"<svg width="21" height="34" xmlns="http://www.w3.org/2000/svg"><rect width="10" height="12" fill="red"/></svg>"#).unwrap();
    assert!(s.contains("#FFFF0000") && s.contains("0 0 21 34") && s.contains("GeometryDrawing"))
}
