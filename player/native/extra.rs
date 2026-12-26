//! Extra video decoders. The packet cursor may run ahead of the display
//! cursor (MPEG lookahead). Seeking replaces the decoder and both cursors.
use super::*;
use oxideav_core::{
    CodecId, CodecParameters, Decoder as Decode, Error, Frame, Packet, RuntimeContext, TimeBase,
    VideoFrame,
};

#[derive(Clone)]
pub(super) struct Config {
    id: &'static str,
    private: Vec<u8>,
}
pub(super) fn format(id: &'static str, private: &[u8]) -> Option<Format> {
    (private.len() <= 1 << 20).then(|| {
        Format::Extra(Config {
            id,
            private: private.to_vec(),
        })
    })
}
pub(super) fn fourcc(tag: &[u8], private: &[u8]) -> Option<Format> {
    match tag {
        b"MJPG" | b"mjpg" | b"JPEG" => Some(Format::Jpeg),
        b"VP80" => format("vp8", &[]),
        b"FFV1" => format("ffv1", private),
        b"XVID" | b"xvid" | b"DIVX" | b"divx" | b"FMP4" | b"DX50" | b"MP4V" => {
            format("mpeg4video", private)
        }
        b"mpg2" | b"MPEG" | b"MPG2" => format("mpeg2video", private),
        b"mpg1" | b"MPG1" => format("mpeg1video", private),
        b"CVID" | b"cvid" => format("cinepak", &[]),
        b"H263" | b"h263" | b"U263" => format("h263", &[]),
        b"MPNG" | b"png " => format("png", &[]),
        b"I420" | b"IYUV" => format("i420", &[]),
        b"YV12" => format("yv12", &[]),
        b"NV12" => format("nv12", &[]),
        b"YUY2" | b"YUYV" | b"yuvs" => format("yuy2", &[]),
        b"UYVY" | b"2vuy" => format("uyvy", &[]),
        _ => None,
    }
}
impl Config {
    pub(super) fn reorder(&self) -> bool {
        matches!(self.id, "mpeg1video" | "mpeg2video" | "mpeg4video")
    }
    fn open(&self, w: usize, h: usize) -> Option<Box<dyn Decode>> {
        let mut ctx = RuntimeContext::default();
        match self.id {
            "vp8" => oxideav_vp8::register(&mut ctx),
            "mpeg1video" | "mpeg2video" => oxideav_mpeg12video::register(&mut ctx),
            "mpeg4video" => oxideav_mpeg4video::register(&mut ctx),
            "ffv1" => oxideav_ffv1::register(&mut ctx),
            "cinepak" => oxideav_cinepak::register(&mut ctx),
            "svq1" => oxideav_svq::register(&mut ctx),
            "h263" => oxideav_h263::register(&mut ctx),
            "prores" => oxideav_prores::register(&mut ctx),
            _ => return None,
        }
        let mut p = CodecParameters::video(CodecId::new(self.id));
        p.width = Some(w as u32);
        p.height = Some(h as u32);
        p.extradata = self.private.clone();
        ctx.codecs.first_decoder(&p).ok()
    }
}
pub(super) struct Video {
    pub(super) config: Config,
    w: usize,
    h: usize,
    codec: Option<Box<dyn Decode>>,
    sent: usize,
    drained: bool,
    planes: Option<VideoFrame>,
    packed: Vec<u8>,
    rgba: bool,
}
impl Video {
    pub(super) fn new(config: Config, w: i32, h: i32) -> Option<Box<Self>> {
        if !cinema_size(w as u32, h as u32) {
            return None;
        }
        Some(Box::new(Self {
            config,
            w: w as usize,
            h: h as usize,
            codec: None,
            sent: 0,
            drained: false,
            planes: None,
            packed: vec![],
            rgba: false,
        }))
    }
    pub(super) fn name(&self) -> &'static str {
        match self.config.id {
            "vp8" => "VP8",
            "mpeg1video" => "MPEG-1",
            "mpeg2video" => "MPEG-2",
            "mpeg4video" => "MPEG-4 Part 2",
            "cinepak" => "Cinepak",
            "prores" => "ProRes",
            "ffv1" => "FFV1",
            "h263" => "H.263",
            "svq1" => "Sorenson Video 1",
            "png" => "PNG",
            "i420" => "I420",
            "nv12" => "NV12",
            "yv12" => "YV12",
            "uyvy" => "UYVY",
            "yuy2" => "YUY2",
            _ => "Video",
        }
    }
    pub(super) fn reset(&mut self, i: usize) {
        self.codec = None;
        self.sent = i;
        self.drained = false;
        self.planes = None;
    }
    pub(super) fn pixels(&self) -> Pixels<'_> {
        if let Some(f) = &self.planes {
            return Pixels::Pitched(std::array::from_fn(|i| {
                (&f.planes[i].data[..], f.planes[i].stride)
            }));
        }
        if self.rgba {
            return Pixels::Jpeg(&self.packed);
        }
        let n = self.w * self.h;
        let (y, uv) = self.packed.split_at(n);
        let (u, v) = uv.split_at(n / 4);
        Pixels::Yuv(y, u, v)
    }
    pub(super) fn read(
        &mut self,
        file: &mut File,
        index: &Index,
        next: usize,
        buf: &mut Vec<u8>,
    ) -> Option<()> {
        if matches!(
            self.config.id,
            "png" | "i420" | "yv12" | "nv12" | "uyvy" | "yuy2"
        ) {
            let e = index.entries.get(next)?;
            buf.resize(e.size as usize, 0);
            at(file, e.offset, buf)?;
            return self.raw(buf);
        }
        if self.codec.is_none() {
            self.codec = Some(self.config.open(self.w, self.h)?);
        }
        let codec = self.codec.as_mut()?;
        self.planes = None;
        // Pull before feeding another packet. Bound malformed streams
        // which accept input but indefinitely postpone their first picture.
        loop {
            match codec.receive_frame() {
                Ok(Frame::Video(f)) => return self.set_frame(f),
                Err(Error::NeedMore) if !self.drained => {}
                _ => return None,
            }
            let Some(e) = index.entries.get(self.sent) else {
                codec.flush().ok()?;
                self.drained = true;
                continue;
            };
            if self.sent > next + 32 {
                return None;
            }
            buf.resize(e.size as usize, 0);
            at(file, e.offset, buf)?;
            let pts = index.composition.get(self.sent).copied().unwrap_or(e.tick);
            let mut packet =
                Packet::new(0, TimeBase::new(1, index.scale as i64), std::mem::take(buf))
                    .with_pts(pts as i64);
            packet.flags.keyframe = e.key;
            codec.send_packet(&packet).ok()?;
            *buf = packet.data;
            self.sent += 1;
        }
    }
    fn set_frame(&mut self, f: VideoFrame) -> Option<()> {
        let (w, h) = (self.w, self.h);
        let p = &f.planes;
        self.rgba = self.config.id == "cinepak";
        if self.rgba {
            let rgb = p.first()?;
            if rgb.stride != 3 * w || rgb.data.len() != rgb.stride * h {
                return None;
            }
            self.packed.resize(w * h * 4, 255);
            for (a, b) in self
                .packed
                .chunks_exact_mut(4)
                .zip(rgb.data.chunks_exact(3))
            {
                a[..3].copy_from_slice(b)
            }
            return Some(());
        }
        if p.len() < 3 || p[0].stride != w || p[0].data.len() != w * h {
            return None;
        }
        let cw = p[1].stride;
        if cw == 0
            || p[2].stride != cw
            || p[1].data.len() != p[2].data.len()
            || p[1].data.len() % cw != 0
        {
            return None;
        }
        let ch = p[1].data.len() / cw;
        if (cw, ch) == (w / 2, h / 2) {
            self.planes = Some(f);
            return Some(());
        }
        // Average full-resolution chroma before presenting as SDL I420.
        // Never reinterpret a deep FFV1 plane as byte samples.
        let quarter = self.config.id == "svq1" && cw == w.div_ceil(4) && ch == h.div_ceil(4);
        if !quarter && !(ch == h && (cw == w || cw == w / 2)) {
            return None;
        }
        self.packed.resize(w * h * 3 / 2, 0);
        self.packed[..w * h].copy_from_slice(&p[0].data);
        for (plane, dst) in p[1..3]
            .iter()
            .zip(self.packed[w * h..].chunks_exact_mut(w * h / 4))
        {
            for (j, row) in dst.chunks_exact_mut(w / 2).enumerate() {
                if quarter {
                    for (x, u) in row.iter_mut().enumerate() {
                        *u = plane.data[j / 2 * cw + x / 2]
                    }
                } else {
                    let (a, b) = plane.data[2 * j * cw..].split_at(cw);
                    if cw == w / 2 {
                        for ((d, u), v) in row.iter_mut().zip(a).zip(b) {
                            *d = ((*u as u16 + *v as u16 + 1) >> 1) as u8
                        }
                    } else {
                        for ((d, u), v) in
                            row.iter_mut().zip(a.chunks_exact(2)).zip(b.chunks_exact(2))
                        {
                            *d = ((u[0] as u16 + u[1] as u16 + v[0] as u16 + v[1] as u16 + 2) >> 2)
                                as u8
                        }
                    }
                }
            }
        }
        Some(())
    }
    fn raw(&mut self, src: &mut Vec<u8>) -> Option<()> {
        let w = self.w;
        let n = w * self.h;
        self.rgba = self.config.id == "png";
        if self.rgba {
            let mut dec = png::Decoder::new(std::io::Cursor::new(&*src));
            dec.set_transformations(png::Transformations::normalize_to_color8());
            let mut r = dec.read_info().ok()?;
            if r.info().width as usize != self.w
                || r.info().height as usize != self.h
                || r.output_buffer_size()? > 4 * n
            {
                return None;
            }
            self.packed.resize(4 * n, 0);
            let info = r.next_frame(&mut self.packed).ok()?;
            if info.color_type != png::ColorType::Rgba {
                let k = info.color_type.samples();
                for i in (0..n).rev() {
                    let s = &self.packed[i * k..][..k];
                    let c = match k {
                        1 => [s[0], s[0], s[0], 255],
                        2 => [s[0], s[0], s[0], s[1]],
                        3 => [s[0], s[1], s[2], 255],
                        _ => return None,
                    };
                    self.packed[4 * i..][..4].copy_from_slice(&c);
                }
            }
            return Some(());
        }
        if matches!(self.config.id, "i420" | "yv12" | "nv12") {
            if src.len() != n + n / 2 {
                return None;
            }
            if self.config.id != "nv12" {
                std::mem::swap(src, &mut self.packed);
                if self.config.id == "yv12" {
                    let (v, u) = self.packed[n..].split_at_mut(n / 4);
                    v.swap_with_slice(u);
                }
                return Some(());
            }
            self.packed.resize(n + n / 2, 0);
            let (y, uv) = self.packed.split_at_mut(n);
            y.copy_from_slice(&src[..n]);
            let (u, v) = uv.split_at_mut(n / 4);
            for ((a, b), pair) in u.iter_mut().zip(v).zip(src[n..].chunks_exact(2)) {
                *a = pair[0];
                *b = pair[1]
            }
            return Some(());
        }
        if src.len() != 2 * n {
            return None;
        }
        self.packed.resize(n + n / 2, 0);
        let (y, uv) = self.packed.split_at_mut(n);
        let (u, v) = uv.split_at_mut(n / 4);
        let l = usize::from(self.config.id == "uyvy");
        let c = 1 - l;
        for (j, rows) in src.chunks_exact(4 * w).enumerate() {
            let (a, b) = rows.split_at(2 * w);
            for i in 0..w / 2 {
                let x = 4 * i;
                let k = 2 * (j * w + i);
                y[k] = a[x + l];
                y[k + 1] = a[x + l + 2];
                y[k + w] = b[x + l];
                y[k + w + 1] = b[x + l + 2];
                u[j * w / 2 + i] = ((a[x + c] as u16 + b[x + c] as u16 + 1) >> 1) as u8;
                v[j * w / 2 + i] = ((a[x + c + 2] as u16 + b[x + c + 2] as u16 + 1) >> 1) as u8;
            }
        }
        Some(())
    }
}
