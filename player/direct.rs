// SDL and Media Foundation use one D3D11 device. Retain the last surface for paused redraws.
#![allow(static_mut_refs)]
use super::*;
static mut ENUM: *mut ID3D11VideoProcessorEnumerator = null_mut();
static mut PROC: *mut ID3D11VideoProcessor = null_mut();
static mut DIMS: (i32, i32, i32, i32) = (0, 0, 0, 0);
macro_rules! call {($obj:expr,$fn:ident $(,$arg:expr)*)=>{{
 let obj=$obj;
 ((*(*obj).lpVtbl).$fn.unwrap())(obj,$($arg),*)
}}}
unsafe fn reset() {
    if !PROC.is_null() {
        call!(PROC, Release);
        PROC = null_mut()
    }
    if !ENUM.is_null() {
        call!(ENUM, Release);
        ENUM = null_mut()
    }
}
pub(super) unsafe fn finish() {
    reset()
}
pub(super) unsafe fn native(
    renderer: *mut SDL_Renderer,
    dst: SDL_Rect,
    w: i32,
    h: i32,
    v: &mut native::Video,
) -> Option<bool> {
    use windows::core::Interface;
    let gpu = v.gpu.as_ref()?;
    let frame = gpu.displayed.as_ref()?;
    let (width, height) = (v.w, v.h);
    if surface(
        renderer,
        dst,
        w,
        h,
        gpu.video.as_raw().cast(),
        gpu.vc.as_raw().cast(),
        gpu.context.as_raw().cast(),
        width,
        height,
        frame.texture.as_raw().cast(),
        frame.slice,
    ) {
        return Some(true);
    }
    reset();
    let i = frame.number;
    if v.recover_display(i, |pixels| upload_pixels(width, height, pixels) == 5)
        .is_some()
    {
        return Some(SDL_RenderCopy(renderer, TEXTURE, null(), &dst) == 0);
    }
    Some(false)
}
unsafe fn surface(
    renderer: *mut SDL_Renderer,
    dst: SDL_Rect,
    w: i32,
    h: i32,
    dev: *mut ID3D11VideoDevice,
    vc: *mut ID3D11VideoContext,
    context: *mut ID3D11DeviceContext,
    width: i32,
    height: i32,
    input: *mut ID3D11Resource,
    slice: u32,
) -> bool {
    if PROC.is_null() || DIMS != (width, height, w, h) {
        reset();
        DIMS = (width, height, w, h);
        let mut desc: D3D11_VIDEO_PROCESSOR_CONTENT_DESC = zeroed();
        desc.InputFrameRate = DXGI_RATIONAL {
            Numerator: 30,
            Denominator: 1,
        };
        desc.OutputFrameRate = desc.InputFrameRate;
        desc.InputWidth = width as _;
        desc.InputHeight = height as _;
        desc.OutputWidth = w as _;
        desc.OutputHeight = h as _;
        if call!(dev, CreateVideoProcessorEnumerator, &desc, &mut ENUM) < 0
            || call!(dev, CreateVideoProcessor, ENUM, 0, &mut PROC) < 0
        {
            return false;
        }
    }
    SDL_RenderFlush(renderer);
    let mut rt = null_mut();
    call!(context, OMGetRenderTargets, 1, &mut rt, null_mut());
    if rt.is_null() {
        return false;
    }
    let mut back = null_mut();
    call!(rt, GetResource, &mut back);
    call!(rt, Release);
    if back.is_null() {
        return false;
    }
    let mut od: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC = zeroed();
    od.ViewDimension = D3D11_VPOV_DIMENSION_TEXTURE2D;
    let mut ov = null_mut();
    let hr = call!(
        dev,
        CreateVideoProcessorOutputView,
        back,
        ENUM,
        &od,
        &mut ov
    );
    call!(back, Release);
    if hr < 0 {
        return false;
    }
    let mut id: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC = zeroed();
    id.ViewDimension = D3D11_VPIV_DIMENSION_TEXTURE2D;
    id.__bindgen_anon_1.Texture2D.ArraySlice = slice;
    let mut iv = null_mut();
    let mut hr = call!(
        dev,
        CreateVideoProcessorInputView,
        input,
        ENUM,
        &id,
        &mut iv
    );
    if hr >= 0 {
        let src = RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        };
        let dest = RECT {
            left: dst.x,
            top: dst.y,
            right: dst.x + dst.w,
            bottom: dst.y + dst.h,
        };
        call!(vc, VideoProcessorSetStreamSourceRect, PROC, 0, 1, &src);
        call!(vc, VideoProcessorSetStreamDestRect, PROC, 0, 1, &dest);
        call!(vc, VideoProcessorSetOutputTargetRect, PROC, 1, &dest);
        let mut stream: D3D11_VIDEO_PROCESSOR_STREAM = zeroed();
        stream.Enable = 1;
        stream.pInputSurface = iv;
        hr = call!(vc, VideoProcessorBlt, PROC, ov, 0, 1, &stream);
        call!(iv, Release);
    }
    call!(ov, Release);
    hr >= 0
}
