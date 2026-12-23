// Direct2D draws the image into a DXGI back buffer. The existing controls
// use its GDI surface between EndDraw and Present. Only the UI thread owns it.
use super::Surface;
use std::sync::{Arc, Weak};
use windows::{
    core::{Interface, Result},
    Win32::{
        Foundation::{HMODULE, HWND},
        Graphics::{
            Direct2D::{Common::*, *},
            Direct3D::D3D_DRIVER_TYPE_HARDWARE,
            Direct3D11::*,
            Dxgi::{Common::*, *},
        },
    },
};
use windows_sys::Win32::Graphics::Gdi::HDC;
struct Device {
    ctx: ID2D1DeviceContext,
    chain: IDXGISwapChain1,
    surface: IDXGISurface1,
    size: (u32, u32),
    frame: Option<(Weak<wannedview::Pic>, ID2D1Bitmap1)>,
}
impl Device {
    unsafe fn new(h: HWND, size: (u32, u32)) -> Result<Self> {
        let mut dev = None;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut dev),
            None,
            None,
        )?;
        let dev = dev.ok_or_else(windows::core::Error::from_thread)?;
        let dx: IDXGIDevice = dev.cast()?;
        let factory: IDXGIFactory2 = dx.GetAdapter()?.GetParent()?;
        let ctx =
            D2D1CreateDevice(&dx, None)?.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: size.0,
            Height: size.1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 1,
            SwapEffect: DXGI_SWAP_EFFECT_DISCARD,
            Flags: DXGI_SWAP_CHAIN_FLAG_GDI_COMPATIBLE.0 as u32,
            ..Default::default()
        };
        let chain = factory.CreateSwapChainForHwnd(&dev, h, &desc, None, None)?;
        factory.MakeWindowAssociation(h, DXGI_MWA_NO_ALT_ENTER)?;
        let surface: IDXGISurface1 = chain.GetBuffer(0)?;
        let target = ctx.CreateBitmapFromDxgiSurface(
            &surface,
            Some(&D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: desc.Format,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: 96.,
                dpiY: 96.,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            }),
        )?;
        ctx.SetTarget(&target);
        Ok(Self {
            ctx,
            chain,
            surface,
            size,
            frame: None,
        })
    }
    unsafe fn draw(
        &mut self,
        s: &Surface,
        rect: D2D_RECT_F,
        color: u32,
        nearest: bool,
    ) -> Result<HDC> {
        let ctx = &self.ctx;
        if !self
            .frame
            .as_ref()
            .is_some_and(|(weak, _)| weak.ptr_eq(&Arc::downgrade(&s.pic)))
        {
            self.frame = None;
            let (width, height) = s.pic.buf.dimensions();
            let bitmap = ctx.CreateBitmap(
                D2D_SIZE_U { width, height },
                Some(s.pixels().as_ptr().cast()),
                width * 4,
                &D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_R8G8B8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_IGNORE,
                    },
                    dpiX: 96.,
                    dpiY: 96.,
                    ..Default::default()
                },
            )?;
            self.frame = Some((Arc::downgrade(&s.pic), bitmap));
        }
        let bmp = &self.frame.as_ref().unwrap().1;
        let channel = |n: u32| ((color >> n) & 255) as f32 / 255.;
        ctx.BeginDraw();
        ctx.Clear(Some(&D2D1_COLOR_F {
            r: channel(0),
            g: channel(8),
            b: channel(16),
            a: 1.,
        }));
        ctx.DrawBitmap(
            bmp,
            Some(&rect),
            1.,
            if nearest {
                D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR
            } else {
                D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC
            },
            None,
            None,
        );
        ctx.EndDraw(None, None)?;
        Ok(self.surface.GetDC(false)?.0)
    }
}
#[derive(Default)]
pub(super) struct Renderer {
    device: Option<Device>,
    failed: bool,
}
impl Renderer {
    pub(super) unsafe fn begin(&mut self, app: &super::App, w: i32, h: i32, b: i32) -> Option<HDC> {
        if self.failed {
            return None;
        }
        let Some(s) = app.shown.as_ref().filter(|s| {
            !app.tools.gallery
                && app.pin.is_none()
                && !app.tools.opt.constrain
                && !app.tools.opt.side
                && s.bgra.is_empty()
                && !s.pic.anim
                && s.pic.buf.len() <= 128 << 20
        }) else {
            if let Some(d) = self.device.as_mut() {
                d.frame = None
            }
            return None;
        };
        let size = (w as u32, h as u32);
        if self.device.as_ref().is_none_or(|d| d.size != size) {
            self.device = None;
            self.device = Device::new(HWND(app.h), size).ok();
        }
        let (u, v) = s.native_dims();
        let p = ((u as f64 * app.scale()).round() as i32).max(1);
        let q = ((v as f64 * app.scale()).round() as i32).max(1);
        let left = ((w - p) / 2 + app.pan.0) as f32;
        let top = ((b - q) / 2 + app.pan.1) as f32;
        let result = self.device.as_mut().and_then(|d| {
            d.draw(
                s,
                D2D_RECT_F {
                    left,
                    top,
                    right: left + p as f32,
                    bottom: top + q as f32,
                },
                app.tools.opt.color,
                app.tools.opt.nearest,
            )
            .ok()
        });
        if result.is_none() {
            self.failed = true;
            self.device = None
        }
        result
    }
    pub(super) unsafe fn present(&mut self) -> bool {
        let Some(d) = self.device.as_ref() else {
            return false;
        };
        if d.surface.ReleaseDC(None).is_err() || d.chain.Present(0, DXGI_PRESENT(0)).is_err() {
            self.device = None;
            self.failed = true;
            return false;
        }
        true
    }
}
