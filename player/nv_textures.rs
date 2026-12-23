// SDL2's D3D11 renderer samples NV12 as two shader resources. Discover them
// through the public D3D11 API, never by indexing SDL private structures.
use super::*;
use windows::{
    core::Interface,
    Win32::Graphics::{
        Direct3D11::{
            ID3D11Device as Device, ID3D11Multithread, ID3D11Texture2D as Texture,
            D3D11_CREATE_DEVICE_SINGLETHREADED as SINGLE, D3D11_TEXTURE2D_DESC as Desc,
            D3D11_USAGE_DEFAULT as DEFAULT,
        },
        Dxgi::{
            Common::{DXGI_FORMAT_R8G8_UNORM as UV, DXGI_FORMAT_R8_UNORM as Y},
            IDXGIDevice,
        },
    },
};
thread_local! {static TEXTURES:std::cell::RefCell<Vec<*mut SDL_Texture>>=const{std::cell::RefCell::new(Vec::new())};}
pub(super) fn slot(i: u8) -> Option<*mut SDL_Texture> {
    TEXTURES.with(|v| v.borrow().get(i as usize).copied())
}
pub(super) unsafe fn close() {
    TEXTURES.with(|v| {
        for t in v.borrow_mut().drain(..) {
            SDL_DestroyTexture(t)
        }
    });
}
pub(super) unsafe fn open(w: i32, h: i32) -> Option<native::nvdec::Planes> {
    if w as i64 * h as i64 > 9_000_000 {
        return None;
    }
    let raw = SDL_RenderGetD3D11Device(RENDERER);
    if raw.is_null() {
        return None;
    }
    let device = Device::from_raw(raw.cast());
    if device.GetCreationFlags() & SINGLE.0 as u32 != 0 {
        return None;
    }
    let adapter = device.cast::<IDXGIDevice>().ok()?.GetAdapter().ok()?;
    if adapter.GetDesc().ok()?.VendorId != 0x10de {
        return None;
    }
    let context = device.GetImmediateContext().ok()?;
    let guard = context
        .cast::<ID3D11Multithread>()
        .or_else(|_| device.cast())
        .ok()?;
    let _ = guard.SetMultithreadProtected(true);
    let mut pairs = vec![];
    for _ in 0..native::GPU_SLOTS {
        let t = SDL_CreateTexture(
            RENDERER,
            SDL_PIXELFORMAT_NV12,
            SDL_TEXTUREACCESS_STATIC as _,
            w,
            h,
        );
        if t.is_null() {
            return None;
        }
        TEXTURES.with(|v| v.borrow_mut().push(t));
        let dst = SDL_Rect {
            x: 0,
            y: 0,
            w: 1,
            h: 1,
        };
        if SDL_RenderCopy(RENDERER, t, null(), &dst) != 0 || SDL_RenderFlush(RENDERER) != 0 {
            return None;
        }
        let mut views = [None, None];
        context.PSGetShaderResources(0, Some(&mut views));
        for (i, view) in views.into_iter().enumerate() {
            let texture: Texture = view?.GetResource().ok()?.cast().ok()?;
            let mut d = Desc::default();
            texture.GetDesc(&mut d);
            if d.Width != (w as u32 >> i)
                || d.Height != (h as u32 >> i)
                || d.Format != [Y, UV][i]
                || d.Usage != DEFAULT
                || d.CPUAccessFlags != 0
                || d.ArraySize != 1
                || d.MipLevels != 1
                || d.SampleDesc.Count != 1
                || pairs.contains(&texture)
            {
                return None;
            }
            pairs.push(texture);
        }
    }
    // End the probe with a non-video draw. No probe is ever presented.
    rect(0, 0, 1, 1, 17, 20, 25);
    if SDL_RenderFlush(RENDERER) != 0 {
        return None;
    }
    Some(native::nvdec::Planes {
        adapter,
        textures: pairs,
    })
}
