// Regenerate after replacing src/logo.png.
fn main() {
    let img=image::open("src/logo.png").unwrap().into_rgba8();
    let icon=image::imageops::resize(&img,96,96,image::imageops::FilterType::Lanczos3);
    std::fs::write("player/mark.rgba",icon.as_raw()).unwrap();
}
