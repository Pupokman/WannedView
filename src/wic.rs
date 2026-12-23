use super::*;
use windows::Win32::{Graphics::Imaging::*, System::Com::*};
struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}
// Decode a still frame in-process when a matching Windows codec is present.
pub(super) fn decode(data: &mut [u8]) -> Res<Pic> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let _apt = Apartment;
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = factory.CreateStream()?;
        stream.InitializeFromMemory(data)?;
        let decoder = factory.CreateDecoderFromStream(
            &stream,
            std::ptr::null(),
            WICDecodeMetadataCacheOnDemand,
        )?;
        frame(&decoder)
    }
}
pub(super) fn jpeg(path: &Path) -> Res<Pic> {
    use std::os::windows::ffi::OsStrExt;
    // Preserve EXIF orientation with the regular reader for APP1 JPEGs.
    let mut file = std::io::BufReader::new(fs::File::open(path)?);
    let mut pair = [0u8; 2];
    file.read_exact(&mut pair)?;
    if pair != [255, 216] {
        return Err("jpeg".into());
    }
    loop {
        file.read_exact(&mut pair)?;
        if pair[0] != 255 || pair[1] == 0xe1 {
            return Err("metadata".into());
        }
        if pair[1] == 0xda {
            break;
        }
        file.read_exact(&mut pair)?;
        let n = u16::from_be_bytes(pair).checked_sub(2).ok_or("length")?;
        file.seek_relative(n as i64)?;
    }
    let name: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let _apt = Apartment;
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let decoder = factory.CreateDecoderFromFilename(
            windows::core::PCWSTR(name.as_ptr()),
            None,
            windows::Win32::Foundation::GENERIC_READ,
            WICDecodeMetadataCacheOnDemand,
        )?;
        frame(&decoder)
    }
}
fn frame(decoder: &IWICBitmapDecoder) -> Res<Pic> {
    unsafe {
        if decoder.GetFrameCount()? != 1 {
            return Err("sequence".into());
        }
        let frame = decoder.GetFrame(0)?;
        let (mut w, mut h) = (0, 0);
        frame.GetSize(&mut w, &mut h)?;
        check(w, h)?;
        let rgba = WICConvertBitmapSource(&GUID_WICPixelFormat32bppRGBA, &frame)?;
        let mut buf = RgbaImage::new(w, h);
        rgba.CopyPixels(std::ptr::null(), w * 4, buf.as_mut())?;
        Ok(still(buf))
    }
}
