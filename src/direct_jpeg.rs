use super::*;
use zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
use zune_jpeg::{JpegDecoder, JpegScale};

// Keep compressed data borrowed and emit directly into the viewer's RGBA allocation.
pub(super) fn decode(bytes: &[u8], target: Option<(u16, u16)>) -> Res<Pic> {
    decode_from(ZCursor::new(bytes), target)
}
pub(super) fn file(item: &Item, target: Option<(u16, u16)>) -> Res<Pic> {
    if item.path.metadata()?.len() > 16 << 20 {
        return decode_from(
            std::io::BufReader::with_capacity(128 << 10, fs::File::open(&item.path)?),
            target,
        );
    }
    decode(&item.data()?, target)
}
fn decode_from(
    input: impl zune_core::bytestream::ZByteReaderTrait,
    target: Option<(u16, u16)>,
) -> Res<Pic> {
    let opts = DecoderOptions::default()
        .set_max_width(65535)
        .set_max_height(65535)
        .jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut decoder = JpegDecoder::new_with_options(input, opts);
    decoder.decode_headers().map_err(|_| "JPEG header")?;
    let (w, h) = decoder.dimensions().ok_or("JPEG dimensions")?;
    check(w as u32, h as u32)?;
    if !matches!(
        decoder.input_colorspace(),
        Some(ColorSpace::YCbCr | ColorSpace::RGB)
    ) {
        return Err("JPEG colorspace".into());
    }
    let orient = decoder
        .exif()
        .and_then(|b| image::metadata::Orientation::from_exif_chunk(b));
    let scale = target.and_then(|(x, y)| {
        [JpegScale::Eighth, JpegScale::Quarter, JpegScale::Half]
            .into_iter()
            .find(|&s| {
                decoder.scaled_dimensions(s).is_some_and(|(a, b)| {
                    a >= x as usize || b >= y as usize
                })
            })
    });
    let (u, v) = scale
        .and_then(|s| decoder.scaled_dimensions(s))
        .unwrap_or((w, h));
    let mut raw = vec![0; 4 * u * v];
    if let Some(scale) = scale {
        if decoder.scaled_output_buffer_size(scale) != Some(raw.len()) {
            return Err("JPEG scale".into());
        }
        decoder
            .decode_scaled_into(scale, &mut raw)
            .map_err(|_| "JPEG scale")?;
    } else {
        if decoder.output_buffer_size() != Some(raw.len()) {
            return Err("JPEG output".into());
        }
        decoder.decode_into(&mut raw).map_err(|_| "JPEG decode")?;
    }
    let buf = RgbaImage::from_raw(u as u32, v as u32, raw).ok_or("JPEG layout")?;
    if let Some(o) = orient {
        let mut img = DynamicImage::ImageRgba8(buf);
        img.apply_orientation(o);
        return Ok(still(img.into_rgba8()));
    }
    Ok(still(buf))
}
#[test]
fn odd_jpeg() {
    let rgb = image::RgbImage::from_fn(81, 63, |x, y| image::Rgb([x as u8, y as u8, 73]));
    let mut buf = Cursor::new(vec![]);
    rgb.write_to(&mut buf, F::Jpeg).unwrap();
    let b = buf.into_inner();
    let pic = decode(&b, None).unwrap();
    assert_eq!(pic.buf, image::load_from_memory(&b).unwrap().to_rgba8());
    let small = decode(&b, Some((10, 8))).unwrap();
    assert_eq!(small.buf.dimensions(), (11, 8));
    assert!(small.buf.pixels().all(|p| p[3] == 255));
    assert!(decode(&b[..50], None).is_err());
}
