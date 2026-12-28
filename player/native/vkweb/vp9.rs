//! VP9 uncompressed frame headers and Vulkan StdVideo VP9 ABI.
//! ash 0.38 predates VK_KHR_video_decode_vp9. The repr(C) layouts below
//! follow Khronos Vulkan-Headers vk_video/vulkan_video_codec_vp9std*.h.
//! Bitfield masks use the little-endian layout on supported x64 targets.
use super::gpu::Gpu;
use std::{ffi::c_void, ptr};
#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Color {
    flags: u32,
    depth: u8,
    x: u8,
    y: u8,
    pad: u8,
    space: u32,
}
#[repr(C)]
#[derive(Default)]
struct Filter {
    flags: u32,
    level: u8,
    sharp: u8,
    update_refs: u8,
    refs: [i8; 4],
    update_modes: u8,
    modes: [i8; 2],
}
#[repr(C)]
#[derive(Default)]
struct Segments {
    flags: u32,
    tree: [u8; 7],
    pred: [u8; 3],
    enabled: [u8; 8],
    data: [[i16; 4]; 8],
}
#[repr(C)]
#[derive(Default)]
struct Picture {
    flags: u32,
    profile: u32,
    kind: u32,
    context: u8,
    reset: u8,
    refresh: u8,
    bias: u8,
    filter: u32,
    q: u8,
    delta: [i8; 3],
    cols: u8,
    rows: u8,
    pad: [u16; 3],
    color: *const Color,
    lf: *const Filter,
    seg: *const Segments,
}
#[repr(C)]
struct Decode {
    ty: u32,
    next: *const c_void,
    picture: *const Picture,
    names: [i32; 3],
    uncompressed: u32,
    compressed: u32,
    tiles: u32,
}
struct Bits<'a>(&'a [u8], usize);
impl Bits<'_> {
    fn read(&mut self, n: usize) -> Option<u32> {
        let mut v = 0;
        for _ in 0..n {
            v = (v << 1) | ((self.0.get(self.1 / 8)? >> (7 - self.1 % 8)) & 1) as u32;
            self.1 += 1;
        }
        Some(v)
    }
    fn flag(&mut self) -> Option<bool> {
        Some(self.read(1)? != 0)
    }
    fn signed(&mut self, n: usize) -> Option<i16> {
        let v = self.read(n)? as i16;
        Some(if self.flag()? { -v } else { v })
    }
    fn sizes(&mut self, w: u32, h: u32) -> Option<()> {
        (self.read(16)? + 1 == w && self.read(16)? + 1 == h).then_some(())
    }
}
#[derive(Default)]
pub(super) struct Parser {
    color: Color,
    lf: Filter,
    seg: Segments,
    prev_shown: bool,
}
impl Parser {
    pub(super) fn color(&self) -> (bool, u32) {
        (
            self.color.flags != 0,
            match self.color.space {
                1 | 3 => 6,
                2 => 1,
                5 => 9,
                _ => 2,
            },
        )
    }
    pub(super) fn open(data: &[u8], w: u32, h: u32, depth: usize, local: bool) -> Option<Gpu> {
        let mut b = Bits(data, 0);
        if b.read(2)? != 2 || b.flag()? {
            return None;
        }
        let ten = b.flag()?;
        if b.read(2)? != 0 {
            return None;
        }
        b.read(2)?;
        if b.read(24)? != 0x498342 || ten && b.flag()? {
            return None;
        }
        // VP9 has no session parameters. The full header is validated before decode.
        unsafe { Gpu::new(w, h, ten, super::gpu::Headers::Vp9, depth, local) }
            .map_err(|e| {
                #[cfg(test)]
                eprintln!("VP9 session {e:?}");
                let _ = e;
            })
            .ok()
    }
    pub(super) fn packet(&mut self, g: &mut Gpu, data: &[u8], w: u32, h: u32) -> Option<()> {
        let last = *data.last()?;
        let mut shown = false;
        let mut end = data.len();
        if last & 0xe0 == 0xc0 {
            let n = (last & 7) as usize + 1;
            let mag = ((last >> 3) & 3) as usize + 1;
            let off = end.checked_sub(2 + n * mag)?;
            if data[off] == last {
                let mut pos = 0;
                for size in data[off + 1..end - 1].chunks_exact(mag) {
                    let len = size
                        .iter()
                        .rev()
                        .fold(0usize, |a, &b| (a << 8) | b as usize);
                    if shown || len == 0 || len > off - pos {
                        return None;
                    }
                    shown = self.decode(g, &data[pos..pos + len], w, h)?;
                    pos += len;
                }
                if pos != off {
                    return None;
                }
                end = 0;
            }
        }
        if end > 0 {
            shown = self.decode(g, data, w, h)?;
        }
        shown.then_some(())
    }
    fn decode(&mut self, g: &mut Gpu, data: &[u8], w: u32, h: u32) -> Option<bool> {
        let mut b = Bits(data, 0);
        if b.read(2)? != 2 || b.flag()? || b.flag()? != g.ten {
            return None;
        }
        if b.flag()? {
            g.show(g.slot(b.read(3)? as usize)? as usize);
            return Some(true);
        }
        let mut p = Picture::default();
        p.profile = if g.ten { 2 } else { 0 };
        p.kind = b.read(1)?;
        let key = p.kind == 0;
        let show = b.flag()?;
        let resilient = b.flag()?;
        let intra = !key && !show && b.flag()?;
        p.flags = resilient as u32 | ((intra as u32) << 1) | ((show as u32) << 6);
        if !key && !resilient {
            p.reset = b.read(2)? as u8;
        }
        let mut names = [-1; 3];
        if key || intra {
            if b.read(24)? != 0x498342 {
                return None;
            }
            let mut color = Color {
                depth: if g.ten { 10 } else { 8 },
                x: 1,
                y: 1,
                space: 1,
                ..Default::default()
            };
            if key || g.ten {
                if g.ten && b.flag()? {
                    return None;
                }
                color.space = b.read(3)?;
                if color.space == 7 {
                    return None;
                }
                color.flags = b.read(1)?;
            }
            self.color = color;
            p.refresh = if key { 255 } else { b.read(8)? as u8 };
            b.sizes(w, h)?;
        } else {
            p.refresh = b.read(8)? as u8;
            for (i, v) in names.iter_mut().enumerate() {
                *v = g.slot(b.read(3)? as usize)?;
                p.bias |= (b.read(1)? as u8) << (i + 1);
            }
            if !b.flag()? && !b.flag()? && !b.flag()? {
                b.sizes(w, h)?;
            }
            if self.prev_shown && !resilient {
                p.flags |= 128;
            }
        }
        if b.flag()? {
            b.sizes(w, h)?;
        }
        if !key && !intra {
            p.flags |= b.read(1)? << 2;
            p.filter = if b.flag()? {
                4
            } else {
                [1, 0, 2, 3][b.read(2)? as usize]
            };
        }
        if !resilient {
            p.flags |= b.read(1)? << 3;
            p.flags |= b.read(1)? << 4;
        } else {
            p.flags |= 16;
        }
        p.context = b.read(2)? as u8;
        if key || intra || resilient {
            self.lf = Filter {
                refs: [1, 0, -1, -1],
                ..Default::default()
            };
            self.seg = Segments::default();
            p.context = 0;
        }
        let f = &mut self.lf;
        f.level = b.read(6)? as u8;
        f.sharp = b.read(3)? as u8;
        f.flags = b.read(1)?;
        f.update_modes = 0;
        f.update_refs = 0;
        if f.flags != 0 && b.flag()? {
            f.flags |= 2;
            for (i, r) in f.refs.iter_mut().enumerate() {
                if b.flag()? {
                    f.update_refs |= 1 << i;
                    *r = b.signed(6)? as i8;
                }
            }
            for (i, m) in f.modes.iter_mut().enumerate() {
                if b.flag()? {
                    f.update_modes |= 1 << i;
                    *m = b.signed(6)? as i8;
                }
            }
        }
        p.q = b.read(8)? as u8;
        for d in &mut p.delta {
            if b.flag()? {
                *d = b.signed(4)? as i8;
            }
        }
        if b.flag()? {
            p.flags |= 32;
            let s = &mut self.seg;
            s.flags &= 8;
            if b.flag()? {
                s.flags |= 1;
                for t in &mut s.tree {
                    *t = if b.flag()? { b.read(8)? as u8 } else { 255 };
                }
                let temporal = b.flag()?;
                if temporal {
                    s.flags |= 2;
                }
                for t in &mut s.pred {
                    *t = if temporal && b.flag()? {
                        b.read(8)? as u8
                    } else {
                        255
                    };
                }
            }
            if b.flag()? {
                s.flags = (s.flags & 3) | 4 | (b.read(1)? << 3);
                s.enabled = [0; 8];
                s.data = [[0; 4]; 8];
                for i in 0..8 {
                    for j in 0..4 {
                        if b.flag()? {
                            s.enabled[i] |= 1 << j;
                            s.data[i][j] = match j {
                                0 => b.signed(8)?,
                                1 => b.signed(6)?,
                                2 => b.read(2)? as i16,
                                _ => 0,
                            };
                        }
                    }
                }
            }
            p.seg = s;
        }
        let sb = w.div_ceil(64);
        while (64u32 << p.cols) < sb {
            p.cols += 1
        }
        while (sb >> (p.cols + 1)) >= 4 && b.flag()? {
            p.cols += 1;
        }
        if b.flag()? {
            p.rows = 1 + b.read(1)? as u8;
        }
        let len = b.read(16)?;
        let compressed = b.1.div_ceil(8) as u32;
        if len == 0 || compressed + len >= data.len() as u32 {
            return None;
        }
        p.lf = f;
        p.color = &self.color;
        let info = Decode {
            ty: 1000514002,
            next: ptr::null(),
            picture: &p,
            names,
            uncompressed: 0,
            compressed,
            tiles: compressed + len,
        };
        // All nested pointers refer to parser state or locals alive through recording.
        let id =
            unsafe { g.decode(data, ptr::from_ref(&info).cast(), &names, p.refresh, None) }.ok()?;
        if show {
            g.show(id)
        }
        self.prev_shown = show;
        Some(show)
    }
}
#[test]
fn layouts() {
    assert_eq!(std::mem::size_of::<Picture>(), 56);
    assert_eq!(std::mem::size_of::<Filter>(), 16);
    assert_eq!(std::mem::size_of::<Segments>(), 88);
    assert_eq!(std::mem::size_of::<Decode>(), 48);
}
