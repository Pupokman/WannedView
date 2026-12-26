// Run from the project root after replacing src/logo.png.
// cargo run --frozen --release --example player_icon
use image::{
    codecs::ico::{IcoEncoder, IcoFrame},
    imageops::{resize, FilterType},
    ExtendedColorType,
};
use std::fs::{self, File};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let img = image::open("src/logo.png")?.into_rgba8();
    assert_eq!(img.width(), img.height());
    assert!(img.width() >= 256);
    let mut frames = Vec::new();
    for size in [16, 20, 24, 32, 40, 48, 64, 80, 96, 128, 192, 256] {
        let icon = resize(&img, size, size, FilterType::Lanczos3);
        if size == 96 {
            fs::write("player/mark.rgba", icon.as_raw())?;
        }
        frames.push(IcoFrame::as_png(
            icon.as_raw(),
            size,
            size,
            ExtendedColorType::Rgba8,
        )?);
    }
    IcoEncoder::new(File::create("app.ico")?).encode_images(&frames)?;
    Ok(())
}
