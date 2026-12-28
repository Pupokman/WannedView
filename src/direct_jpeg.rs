use super::*;
use zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
use zune_jpeg::{JpegDecoder, JpegScale};

#[derive(Clone, Copy)]
enum Request {
    Preview(Option<(u16, u16)>),
    Window(u32, u32),
}

// Keep compressed data borrowed and emit directly into the viewer's RGBA allocation.
pub(super) fn decode(bytes: &[u8], target: Option<(u16, u16)>) -> Res<Pic> {
    decode_from(ZCursor::new(bytes), Request::Preview(target))
}
pub(super) fn file(item: &Item, target: Option<(u16, u16)>) -> Res<Pic> {
    open(item, Request::Preview(target))
}
pub(super) fn fit(item: &Item, (x, y): (u32, u32)) -> Res<Pic> {
    open(item, Request::Window(x, y))
}
fn open(item: &Item, request: Request) -> Res<Pic> {
    let f = fs::File::open(&item.path)?;
    let len = f.metadata()?.len();
    if len > 384 << 20 {
        return Err("JPEG too large".into());
    }
    if len > 16 << 20 {
        return decode_from(std::io::BufReader::with_capacity(128 << 10, f), request);
    }
    let mut data = vec![0; len as usize];
    f.take(len).read_exact(&mut data)?;
    decode_from(ZCursor::new(&data), request)
}
fn decode_from(input: impl zune_core::bytestream::ZByteReaderTrait, request: Request) -> Res<Pic> {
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
    // EXIF rotations swap the display axes, both for scale selection and
    // for the full-resolution dimensions reported to zoom and cache code.
    let swapped = orient.is_some_and(|o| o.to_exif() >= 5);
    let (width, height) = if swapped {
        (h as u32, w as u32)
    } else {
        (w as u32, h as u32)
    };
    let scale = match request {
        Request::Preview(target) => target.and_then(|(x, y)| {
            let (x, y) = if swapped { (y, x) } else { (x, y) };
            [JpegScale::Eighth, JpegScale::Quarter, JpegScale::Half]
                .into_iter()
                .find(|&s| {
                    decoder
                        .scaled_dimensions(s)
                        .is_some_and(|(a, b)| a >= x as usize || b >= y as usize)
                })
        }),
        Request::Window(x, y) if x > 0 && y > 0 => match (width / x).max(height / y) {
            8.. => Some(JpegScale::Eighth),
            4.. => Some(JpegScale::Quarter),
            2.. => Some(JpegScale::Half),
            _ => None,
        }
        .filter(|&s| decoder.scaled_dimensions(s).is_some()),
        Request::Window(_, _) => None,
    };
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
    let mut pic = if let Some(o) = orient {
        let mut img = DynamicImage::ImageRgba8(buf);
        img.apply_orientation(o);
        still(img.into_rgba8())
    } else {
        still(buf)
    };
    if matches!(request, Request::Window(..)) && pic.buf.dimensions() != (width, height) {
        pic.source = Some((width, height));
    }
    Ok(pic)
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
    // EXIF orientation 6. The 81×63 image displays as 63×81, so the
    // 40×20 viewport permits a quarter-size preview, not half-size.
    let mut rotated = b[..2].to_vec();
    rotated.extend_from_slice(
        b"\xff\xe1\x00\x22Exif\0\0II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0",
    );
    rotated.extend_from_slice(&b[2..]);
    let fit = decode_from(ZCursor::new(&rotated), Request::Window(40, 20)).unwrap();
    assert_eq!(fit.source, Some((63, 81)));
    assert_eq!(fit.buf.dimensions(), (16, 21));
}
