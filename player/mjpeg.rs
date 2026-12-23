// Both container readers send self-contained baseline JPEGs to this decoder.
// explicit quantization and Huffman tables take this path.
use zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
use zune_jpeg::JpegDecoder;
pub fn unpack(data: &[u8], w: i32, h: i32, out: &mut Vec<u8>) -> bool {
    if w <= 0
        || h <= 0
        || w > 8192
        || h > 8192
        || !data.starts_with(&[255, 216])
        || !data.ends_with(&[255, 217])
    {
        return false;
    }
    let mut rest = &data[2..];
    let (mut sof, mut dqt, mut dht) = (false, false, false);
    while let [255, marker, hi, lo, ..] = rest {
        if *marker == 218 {
            break;
        }
        let n = u16::from_be_bytes([*hi, *lo]) as usize;
        if n < 2 || n + 2 > rest.len() {
            return false;
        }
        match *marker {
            192 => sof = true,
            196 => dht = true,
            219 => dqt = true,
            224..=239 | 254 | 221 => (),
            _ => return false,
        }
        rest = &rest[n + 2..]
    }
    if !(sof && dqt && dht) {
        return false;
    }
    let options = DecoderOptions::default()
        .set_max_width(8192)
        .set_max_height(8192)
        .jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(data), options);
    let n = w as usize * h as usize * 4;
    if decoder.decode_headers().is_err()
        || decoder.dimensions() != Some((w as usize, h as usize))
        || decoder.input_colorspace() != Some(ColorSpace::YCbCr)
        || decoder.output_buffer_size() != Some(n)
    {
        return false;
    }
    out.resize(n, 0);
    decoder.decode_into(out).is_ok()
}
