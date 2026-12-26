use wannedview::*;
fn main() {
    let a: Vec<_> = std::env::args().collect();
    let i = Item::file(a[2].clone().into());
    if a[1] == "generate" {
        image::RgbImage::from_fn(3840, 2160, |x, y| {
            image::Rgb([(x / 8) as u8, (y / 5) as u8, ((x ^ y) / 8) as u8])
        })
        .save(i.path)
        .unwrap();
        return;
    }
    let start = std::time::Instant::now();
    let p = match a[1].as_str() {
        "warm" => quick_view(
            &i,
            (1920, 1080),
            &i.path.parent().unwrap().join("wv-fit"),
            disk_epoch(),
            || false,
        ),
        "fit" => display(&i, (1920, 1080), || false),
        "thumb" => thumbnail_cached(&i, std::path::Path::new("")).map(still),
        "cached" => thumbnail_cached(&i, &i.path.parent().unwrap().join("wv-bench")).map(still),
        "full" => read(&i),
        "open" => load_frame(&i, false),
        "gallery" => load_frame(&i, true),
        _ => panic!(),
    }
    .unwrap();
    println!(
        "{} {} {}",
        start.elapsed().as_secs_f64() * 1000.,
        p.buf.width(),
        p.buf.height()
    );
    if let Some(path) = std::env::var_os("WV_RGBA") {
        use std::io::Write;
        std::fs::File::create_new(path).unwrap().write_all(p.buf.as_raw()).unwrap();
    }
    std::hint::black_box(p);
}
