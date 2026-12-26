// One compressed temporal unit per Matroska video block. The decoded image
// can keep its original ref-counted planes through presentation.
use super::schedule::{Governor, Plan};
use super::*;
use crate::scale420::Scaler;
use rav1d::{
    include::dav1d::{
        data::Dav1dData,
        dav1d::{Dav1dContext, Dav1dSettings},
        headers::DAV1D_PIXEL_LAYOUT_I420,
        picture::Dav1dPicture,
    },
    src::lib::*,
};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{
    mpsc::{sync_channel, Receiver, Sender},
    Arc,
};
use std::time::Instant;
use std::{mem::MaybeUninit, ptr::NonNull};
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Codec {
    Av1,
    Vp9,
    Hevc,
}
// Only constructed from completed, positive-stride 8-bit I420 pictures
// using rav1d's default allocator. No user data or custom release callbacks.
struct Picture(Dav1dPicture);
// SAFETY: a completed frame is immutable. Ownership of one reference moves
// to the render thread. The default pool is Arc-backed and synchronized.
unsafe impl Send for Picture {}
impl Drop for Picture {
    fn drop(&mut self) {
        // SAFETY: exactly one owner for the reference returned by get_picture.
        unsafe { dav1d_picture_unref(Some(NonNull::from(&mut self.0))) }
    }
}
impl Picture {
    fn packed(&self) -> bool {
        let w = self.0.p.w as isize;
        self.0.stride == [w, w / 2]
    }
    fn rows(&self, i: usize) -> (&[u8], usize) {
        let height = self.0.p.h as usize >> usize::from(i != 0);
        let pitch = self.0.stride[i.min(1)] as usize;
        // SAFETY: the default rav1d pool zero-initializes complete padded
        // planes (pop_init). receive checked stride, dimensions and format.
        // Only the visible width is read by Scaler. The picture stays held.
        let data = unsafe {
            std::slice::from_raw_parts(
                self.0.data[i].unwrap().as_ptr().cast::<u8>(),
                pitch * height,
            )
        };
        (data, pitch)
    }
    fn pixels(&self) -> Pixels<'_> {
        assert!(self.packed());
        let n = self.0.p.w as usize * self.0.p.h as usize;
        // SAFETY: receive verified each plane, stride, dimensions and bit depth.
        // The picture reference outlives the returned slices.
        let plane = |i: usize, len| unsafe {
            std::slice::from_raw_parts(self.0.data[i].unwrap().as_ptr().cast::<u8>(), len)
        };
        Pixels::Yuv(plane(0, n), plane(1, n / 4), plane(2, n / 4))
    }
}

// Read directly into the decoder-owned buffer. If the decoder asks us
// to consume an older frame, keep this packet for the next send attempt.
#[derive(Default)]
struct Pending(Dav1dData);
impl Pending {
    fn fill(&mut self, file: &mut File, e: &Entry, id: usize) -> Option<bool> {
        let size = e.size as usize;
        if size == 0 || self.0.r#ref.is_some() {
            return None;
        }
        // SAFETY: rav1d allocates a zeroed, uniquely owned buffer of size
        // bytes. No decoder references exist until submit runs.
        let bytes = unsafe {
            let p = dav1d_data_create(Some(NonNull::from(&mut self.0)), size);
            if p.is_null() {
                return None;
            }
            std::slice::from_raw_parts_mut(p, size)
        };
        at(file, e.offset, bytes)?;
        self.0.m.timestamp = id as i64;
        Some(e.key && independent_sequence(bytes))
    }
}
// Only reopen on a container sync sample with a fresh sequence header.
// Permit a leading empty temporal delimiter. Other layouts keep the
// current decoder including its reference pictures.
fn independent_sequence(bytes: &[u8]) -> bool {
    let b = bytes.strip_prefix(&[0x12, 0]).unwrap_or(bytes);
    b.len() >= 3 && b[0] == 0x0a && b[1] != 0
}
#[test]
fn sequence_boundary() {
    assert!(independent_sequence(&[0x0a, 1, 0]));
    assert!(independent_sequence(&[0x12, 0, 0x0a, 1, 0]));
    for b in [
        &[][..],
        &[0x0a],
        &[0x12, 0],
        &[0x32, 1, 0],
        &[0x12, 0, 0x32, 1, 0],
    ] {
        assert!(!independent_sequence(b));
    }
}
impl Drop for Pending {
    fn drop(&mut self) {
        if self.0.r#ref.is_some() {
            // SAFETY: the caller owns any unconsumed packet on early exit.
            unsafe { dav1d_data_unref(Some(NonNull::from(&mut self.0))) }
        }
    }
}
struct Av1(Option<Dav1dContext>);
impl Drop for Av1 {
    fn drop(&mut self) {
        unsafe { dav1d_close(Some(NonNull::from(&mut self.0))) }
    }
}
impl Av1 {
    fn new(w: usize, h: usize, plan: Plan) -> Option<Self> {
        unsafe {
            let mut tmp = MaybeUninit::<Dav1dSettings>::uninit();
            dav1d_default_settings(NonNull::new(tmp.as_mut_ptr())?);
            let mut settings = tmp.assume_init();
            settings.n_threads = plan.pool as i32;
            settings.max_frame_delay = plan.parallel as i32;
            #[cfg(test)]
            if let Ok(v) = std::env::var("WV_AV1_TEST_THREADS") {
                settings.n_threads = v.parse::<i32>().unwrap().clamp(1, 8);
                settings.max_frame_delay = std::env::var("WV_AV1_TEST_DELAY")
                    .unwrap_or(v)
                    .parse::<i32>()
                    .unwrap()
                    .clamp(1, settings.n_threads);
            }
            settings.all_layers = 0;
            settings.frame_size_limit = (w.next_multiple_of(128) * h.next_multiple_of(128)) as u32;
            let mut ctx = None;
            let rc = dav1d_open(
                Some(NonNull::from(&mut ctx)),
                Some(NonNull::from(&mut settings)),
            );
            if rc.0 != 0 || ctx.is_none() {
                return None;
            }
            Some(Self(ctx))
        }
    }
    fn activate(&mut self, count: usize) {
        if let Some(ctx) = self.0 {
            // SAFETY: the worker owns this live decoder until Av1::drop.
            unsafe { wv_worker_limit(ctx, count) }
        }
    }
    fn submit(&mut self, input: &mut Pending) -> Option<bool> {
        // SAFETY: both arguments are live and exclusive to the worker.
        // On success send_data takes ownership and clears the input.
        let status = unsafe { dav1d_send_data(self.0, Some(NonNull::from(&mut input.0))).0 };
        {
            match status {
                0 => Some(true),
                -11 => Some(false),
                _ => None,
            }
        }
    }
    fn receive(
        &mut self,
        w: usize,
        h: usize,
        out: &mut Vec<u8>,
        direct: &mut Option<Box<Picture>>,
    ) -> Option<Option<usize>> {
        unsafe {
            let mut pic = Dav1dPicture::default();
            let status = dav1d_get_picture(self.0, Some(NonNull::from(&mut pic))).0;
            if status == -11 {
                return Some(None);
            }
            if status != 0 {
                return None;
            }
            let id = pic.m.timestamp;
            let held = Picture(pic);
            let p = &held.0;
            if p.p.bpc == 8
                && p.p.w == w as i32
                && p.p.h == h as i32
                && p.p.layout == DAV1D_PIXEL_LAYOUT_I420
                && (w as isize..=16384).contains(&p.stride[0])
                && ((w / 2) as isize..=8192).contains(&p.stride[1])
                && p.data.iter().all(Option::is_some)
                && p.r#ref.is_some()
            {
                *direct = Some(Box::new(held));
            } else {
                *direct = None;
                out.resize(w * h * 3 / 2, 0);
                copy_picture(p, w, h, out)?;
            }
            Some(Some(id.try_into().ok()?))
        }
    }
}
// Dispatch once per row or plane, so LLVM can vectorize constant shifts.
fn narrow(dst: &mut [u8], src: &[u16], bits: i32) {
    fn pack<const SHIFT: u32>(dst: &mut [u8], src: &[u16]) {
        for (d, x) in dst.iter_mut().zip(src) {
            *d = (x >> SHIFT) as u8;
        }
    }
    match bits {
        8 => pack::<0>(dst, src),
        10 => pack::<2>(dst, src),
        12 => pack::<4>(dst, src),
        _ => unreachable!(),
    }
}

#[test]
fn narrow_exact() {
    for depth in [8, 10, 12] {
        let raw: Vec<u16> = (0..1 << depth).collect();
        let mut out = vec![0; raw.len()];
        narrow(&mut out, &raw, depth);
        assert!(out
            .iter()
            .zip(raw)
            .all(|(&d, x)| d == (x >> (depth - 8)) as u8));
    }
}

// The decoder owns these rows until picture_unref. Validate dimensions and
// format before looking at plane pointers, including 10/12-bit source frames.
unsafe fn copy_picture(p: &Dav1dPicture, w: usize, h: usize, out: &mut [u8]) -> Option<()> {
    if p.p.w != w as i32
        || p.p.h != h as i32
        || p.p.layout != DAV1D_PIXEL_LAYOUT_I420
        || !matches!(p.p.bpc, 8 | 10 | 12)
    {
        return None;
    }
    let mut offset = 0;
    for i in 0..3 {
        let (width, height) = if i == 0 {
            (w, h)
        } else {
            (w.div_ceil(2), h.div_ceil(2))
        };
        let stride = p.stride[i.min(1)];
        let bpp = if p.p.bpc == 8 { 1 } else { 2 };
        if stride.unsigned_abs() < width * bpp {
            return None;
        }
        let src = p.data[i]?.as_ptr().cast::<u8>();
        for row in 0..height {
            let line = src.offset(stride.checked_mul(row as isize)?);
            let dst = out.get_mut(offset..offset + width)?;
            if bpp == 1 {
                std::ptr::copy_nonoverlapping(line, dst.as_mut_ptr(), width)
            } else if line.cast::<u16>().is_aligned() {
                // The checked stride covers all visible samples in this row.
                narrow(
                    dst,
                    std::slice::from_raw_parts(line.cast::<u16>(), width),
                    p.p.bpc,
                );
            } else {
                for (j, s) in dst.iter_mut().enumerate() {
                    *s = (line.cast::<u16>().add(j).read_unaligned() >> (p.p.bpc - 8)) as u8
                }
            }
            offset += width;
        }
    }
    Some(())
}
#[derive(Clone, Copy)]
struct Preview {
    w: i32,
    h: i32,
    rgb: bool,
}
type ReadyFrame = (usize, Vec<u8>, Option<Box<Picture>>, Option<Preview>);
struct Worker {
    // Return a buffer after staging so a new burst of decode work
    // does not compete with the texture upload on a busy CPU.
    returned: Option<Vec<u8>>,
    ready: Arc<AtomicU32>,
    primed: Option<Receiver<()>>,
    receive: Option<Receiver<ReadyFrame>>,
    recycle: Option<Sender<Vec<u8>>>,
    join: Option<std::thread::JoinHandle<bool>>,
    scale_job: Option<std::thread::JoinHandle<bool>>,
    finish: Option<Sender<()>>,
}
impl Worker {
    fn resume(&mut self) {
        if let (Some(tx), Some(buf)) = (&self.recycle, self.returned.take()) {
            let _ = tx.send(buf);
        }
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.finish.take();
        self.receive.take();
        self.recycle.take();
        if let Some(thread) = self.join.take() {
            let _ = thread.join();
        }
        if let Some(thread) = self.scale_job.take() {
            let _ = thread.join();
        }
    }
}
pub(super) struct Web {
    worker: Option<Worker>,
    target: Arc<AtomicU32>,
    scaled: Option<Preview>,
    #[cfg(windows)]
    nv: Option<frame_pipe::Pipe>,
    #[cfg(windows)]
    try_nv: bool,
    #[cfg(windows)]
    pub(super) planes: Option<nvdec::Planes>,
    pub(super) codec: Codec,
    pub(super) pitched: bool,
    pub(super) hevc: Option<hevc::Config>,
    w: usize,
    h: usize,
    buf: Vec<u8>,
    direct: Option<Box<Picture>>,
    av1: Option<Av1>,
    vp9: Option<Box<oxideav_vp9::Vp9SequenceDecoder>>,
}
impl Web {
    pub(super) fn new(codec: Codec, w: i32, h: i32) -> Option<Self> {
        if !super::cinema_size(w as u32, h as u32) {
            return None;
        }
        let (w, h) = (w as usize, h as usize);
        Some(Self {
            codec,
            hevc: None,
            pitched: false,
            w,
            h,
            worker: None,
            target: Arc::new(AtomicU32::new(0)),
            scaled: None,
            #[cfg(windows)]
            nv: None,
            #[cfg(windows)]
            try_nv: false,
            #[cfg(windows)]
            planes: None,
            buf: Vec::new(),
            direct: None,
            av1: None,
            vp9: None,
        })
    }
    #[cfg(windows)]
    pub(super) fn accelerate(&mut self) -> bool {
        self.try_nv = true;
        true
    }
    #[cfg(windows)]
    fn hardware(&self, mut f: File, index: Arc<Index>, from: usize) -> Option<frame_pipe::Pipe> {
        let (codec, w, h) = (self.codec, self.w, self.h);
        let planes = self.planes.clone();
        let config = self.hevc.clone();
        frame_pipe::Pipe::produce(
            from,
            index.entries.len(),
            if planes.is_some() { 1 } else { w * h * 3 / 2 },
            move |writer| {
                let Some(mut session) = nvdec::Session::new(codec, w, h, planes, writer) else {
                    return;
                };
                let mut packet = Vec::new();
                let mut annex = Vec::new();
                for (i, e) in index.entries.iter().enumerate().skip(from) {
                    packet.resize(e.size as usize, 0);
                    if at(&mut f, e.offset, &mut packet).is_none() {
                        return;
                    }
                    let bytes = if let Some(cfg) = &config {
                        if cfg.packet(&packet, e.key, &mut annex).is_none() {
                            return;
                        }
                        &annex
                    } else {
                        &packet
                    };
                    let ts = index.composition.get(i).copied().unwrap_or(e.tick);
                    if !session.submit(bytes, (index.seconds(ts) * 1_000_000.).round() as u64) {
                        return;
                    }
                }
                session.submit(&[], 0);
            },
        )
    }
    #[cfg(windows)]
    pub(super) fn nv_frame(&self) -> Option<&[u8]> {
        self.nv.as_ref()?.frame()
    }
    pub(super) fn reset(&mut self) {
        self.worker.take();
        self.scaled = None;
        self.direct.take();
        #[cfg(windows)]
        self.nv.take();
    }
    pub(super) fn resume(&mut self) {
        if let Some(w) = self.worker.as_mut() {
            w.resume();
        }
    }
    pub(super) fn prime(&mut self) {
        self.resume();
        if let Some(rx) = self.worker.as_mut().and_then(|w| w.primed.take()) {
            // Only on startup. Short movies disconnect as soon as the worker finishes.
            let _ = rx.recv_timeout(std::time::Duration::from_millis(330));
        }
    }
    pub(super) fn set_target(&self, w: i32, h: i32, rgb: bool) {
        // One atomic value prevents pairing old width with new height during resize.
        let size = if w >= 4
            && h >= 4
            && w <= 8192
            && h <= 8192
            && w % 2 == 0
            && h % 2 == 0
            && (w as usize) * 2 <= self.w
            && (h as usize) * 2 <= self.h
        {
            ((rgb as u32) << 31) | ((w as u32) << 16) | (h as u32)
        } else {
            0
        };
        self.target.store(size, Ordering::Relaxed);
    }
    pub(super) fn scaled_size(&self) -> Option<(i32, i32)> {
        self.scaled.map(|p| (p.w, p.h))
    }
    fn downscale(&mut self, scale: &mut [Scaler; 3], target: u32) -> Option<Preview> {
        if target == 0 {
            return None;
        }
        let (w, h) = (self.w, self.h);
        let (dw, dh) = (
            ((target >> 16) & 0x7fff) as usize,
            (target & 0xffff) as usize,
        );
        let [(y, py), (u, pu), (v, pv)] = if let Some(p) = &self.direct {
            [p.rows(0), p.rows(1), p.rows(2)]
        } else {
            let Pixels::Yuv(y, u, v) = self.frame() else {
                return None;
            };
            [(y, w), (u, w / 2), (v, w / 2)]
        };
        let [sy, su, sv] = scale;
        let luma = sy.pitched(y, w, h, py, dw, dh)?;
        let cb = su.pitched(u, w / 2, h / 2, pu, dw / 2, dh / 2)?;
        let cr = sv.pitched(v, w / 2, h / 2, pv, dw / 2, dh / 2)?;
        self.direct.take();
        #[cfg(target_arch = "x86_64")]
        if target >> 31 != 0 && dw >= 32 && is_x86_feature_detected!("avx2") {
            self.buf.resize(dw * dh * 4, 0);
            // SAFETY: the three scaled planes live in separate scaler
            // allocations. The checked even dimensions fit in 8192x8192.
            unsafe {
                crate::software_rgb::convert(luma, cb, cr, dw, dh, self.buf.as_mut_ptr(), dw * 4)
            }
            return Some(Preview {
                w: dw as i32,
                h: dh as i32,
                rgb: true,
            });
        }
        self.buf.clear();
        self.buf.reserve(dw * dh * 3 / 2);
        self.buf.extend_from_slice(luma);
        self.buf.extend_from_slice(cb);
        self.buf.extend_from_slice(cr);
        Some(Preview {
            w: dw as i32,
            h: dh as i32,
            rgb: false,
        })
    }
    pub(super) fn frame(&self) -> Pixels<'_> {
        if let Some(p) = &self.direct {
            if self.pitched && !p.packed() {
                return Pixels::Pitched([p.rows(0), p.rows(1), p.rows(2)]);
            }
            return p.pixels();
        }
        if let Some(p) = self.scaled {
            if p.rgb {
                return Pixels::Bitmap(&self.buf, 4, p.w as usize * 4);
            }
        }
        let len = self
            .scaled
            .map_or(self.w * self.h, |p| (p.w * p.h) as usize);
        let (y, uv) = self.buf.split_at(len);
        let (u, v) = uv.split_at(uv.len() / 2);
        Pixels::Yuv(y, u, v)
    }
    fn decode_vp9(&mut self, bytes: &[u8]) -> Option<bool> {
        let decoder = self.vp9.get_or_insert_with(|| {
            let mut decoder = Box::new(oxideav_vp9::Vp9SequenceDecoder::new());
            let cores = std::thread::available_parallelism().map_or(1, usize::from);
            let useful = match self.w * self.h {
                0..=230_400 => 1,
                230_401..=921_600 => 3,
                921_601..=2_073_600 => 5,
                _ => 8,
            };
            let budget = cores.saturating_sub(1).clamp(1, useful);
            decoder.set_execution_context(&oxideav_core::ExecutionContext::with_threads(budget));
            decoder
        });
        let mut shown = false;
        for piece in oxideav_vp9::split_superframe(bytes) {
            let Some(p) = decoder.push_frame(piece).ok()? else {
                continue;
            };
            if p.width as usize != self.w
                || p.height as usize != self.h
                || !p.subsampling_x
                || !p.subsampling_y
                || !matches!(p.bit_depth, 8 | 10 | 12)
            {
                return None;
            }
            let n = self.w * self.h;
            if p.y.len() != n
                || p.u.len() != n / 4
                || p.v.len() != n / 4
                || self.buf.len() != n * 3 / 2
            {
                return None;
            }
            let (y, uv) = self.buf.split_at_mut(n);
            let (u, v) = uv.split_at_mut(n / 4);
            for (dst, src) in [(y, &p.y), (u, &p.u), (v, &p.v)] {
                narrow(dst, src, p.bit_depth as i32);
            }
            shown = true;
        }
        Some(shown)
    }
    fn prepare_frame(
        &mut self,
        scalers: &mut [Scaler; 3],
        target: u32,
        id: usize,
    ) -> Option<ReadyFrame> {
        let size = self.downscale(scalers, target);
        // Unscaled display and the frame export API use packed I420.
        if !self.pitched && size.is_none() && self.direct.as_ref().is_some_and(|p| !p.packed()) {
            let p = self.direct.take()?;
            self.buf.resize(self.w * self.h * 3 / 2, 0);
            // SAFETY: retained default-allocator picture, validated at receive.
            unsafe { copy_picture(&p.0, self.w, self.h, &mut self.buf) }?;
        }
        Some((id, std::mem::take(&mut self.buf), self.direct.take(), size))
    }
    fn prefetch(&mut self, mut f: File, index: Arc<Index>, from: usize) -> Option<Worker> {
        let (w, h, codec) = (self.w, self.h, self.codec);
        let pitched = self.pitched;
        let mut plan = Plan::for_stream(w, h, &index);
        if codec == Codec::Av1
            && plan.parallel == 1
            && w * h >= 3_200_000
            && self.target.load(Ordering::Relaxed) != 0
            && plan.queue >= 5
        {
            // The scaler can hold more *finished* pictures for a small
            // window. Leave enough headroom to cross a keyframe burst.
            let target = self.target.load(Ordering::Relaxed);
            let pixels = (target & 65535) * ((target >> 16) & 32767);
            plan.queue = if pixels <= 524288 && w * h >= 6_000_000 {
                10
            } else {
                8
            };
            plan.prime = 7;
        }
        // In a small viewport the extra slots hold scaled pictures, not
        // additional full-resolution AV1 reference buffers.
        let depth = if codec == Codec::Av1 {
            plan.queue
        } else if w * h > 4_000_000 {
            1
        } else {
            2
        };
        let (finish, finished) = std::sync::mpsc::channel();
        let (signal, primed) = sync_channel(1);
        let target = Arc::clone(&self.target);
        // A rendezvous keeps at most one source picture in the scaler.
        // A separate stage lets the next large AV1 picture start decoding
        // while we shrink and convert the last one. Tokens still bound the
        // total number of frames, including both stages.
        let split = codec == Codec::Av1
            && plan.parallel == 1
            && w * h >= 3_200_000
            && plan.pool >= 3
            && target.load(Ordering::Relaxed) != 0;
        let (output, rx) = sync_channel(depth);
        let (tx, scale_job) = if split {
            let (tx, frames) = sync_channel::<ReadyFrame>(0);
            let viewport = target.clone();
            let job = std::thread::Builder::new()
                .name("wv-viewport".into())
                .spawn(move || {
                    let Some(mut view) = Web::new(codec, w as i32, h as i32) else {
                        return false;
                    };
                    view.pitched = pitched;
                    let mut filters = Default::default();
                    for (id, buf, direct, _) in frames {
                        view.buf = buf;
                        view.direct = direct;
                        let Some(frame) =
                            view.prepare_frame(&mut filters, viewport.load(Ordering::Relaxed), id)
                        else {
                            return false;
                        };
                        if output.send(frame).is_err() {
                            break;
                        }
                    }
                    true
                })
                .ok()?;
            (tx, Some(job))
        } else {
            (output, None)
        };
        let ready = Arc::new(AtomicU32::new(0));
        let buffered = Arc::clone(&ready);
        let (give, take) = std::sync::mpsc::channel();
        for _ in 0..depth {
            give.send(Vec::<u8>::new()).ok()?
        }
        let job = std::thread::Builder::new()
            .name("wv-web-video".into())
            .stack_size(4 << 20)
            .spawn(move || {
                let Some(mut cpu) = Web::new(codec, w as i32, h as i32) else {
                    return false;
                };
                cpu.pitched = pitched;
                let mut scalers: [Scaler; 3] = Default::default();
                let mut compressed = Vec::new();
                let mut packet = Pending::default();
                let mut first = from;
                while first > 0 && !index.entries[first].key {
                    first -= 1
                }
                let mut governor = Governor::new(plan);
                let mut sent = 0;
                let mut reuse = true;
                // A decoded AV1 picture may belong to an earlier packet. Keep
                // its own index for presentation and drain after the last input.
                let mut i = first;
                let mut next = from;
                let count = index.entries.len();
                let mut pending = false;
                let mut retried = false;
                let mut low = 0u8;
                let mut promote = false;
                #[cfg(test)]
                let force = std::env::var_os("WV_TEST_PROMOTE").is_some();
                #[cfg(not(test))]
                let force = false;
                while next < count {
                    if reuse {
                        let before = Instant::now();
                        let Ok(buf) = take.recv() else { return true };
                        let available = buffered.load(Ordering::Relaxed) as usize;
                        if plan.parallel == 1
                            && plan.pool >= 3
                            && plan.queue >= 5
                            && w * h >= 3_200_000
                            && sent >= 12
                            && split
                        {
                            low = if available <= depth / 2 {
                                low.saturating_add(1)
                            } else {
                                0
                            };
                            // A single late wakeup is noise. Several low
                            // readings mean the next GOP needs more throughput.
                            if low >= 2 {
                                promote = true;
                            }
                            if available >= depth - 1 {
                                promote = false;
                            }
                        }
                        if let Some(av1) = cpu.av1.as_mut() {
                            if let Some(n) = governor
                                .update(before.elapsed(), buffered.load(Ordering::Relaxed) as usize)
                            {
                                av1.activate(n);
                            }
                        }
                        cpu.buf = buf;
                        if codec == Codec::Vp9 {
                            cpu.buf.resize(w * h * 3 / 2, 0);
                        }
                    }
                    if codec == Codec::Vp9 && i < count {
                        let e = &index.entries[i];
                        compressed.resize(e.size as usize, 0);
                        if at(&mut f, e.offset, &mut compressed).is_none() {
                            return false;
                        }
                    }
                    let Some(output) = attempt(|| match codec {
                        Codec::Av1 => {
                            if cpu.av1.is_none() {
                                cpu.av1 = Some(Av1::new(w, h, plan)?);
                            }
                            let decoder = cpu.av1.as_mut()?;
                            if i < count {
                                if !pending {
                                    let sync = packet.fill(&mut f, &index.entries[i], i)?;
                                    // All submitted timestamps must already be
                                    // delivered. Never throw away delayed output.
                                    if (promote || force)
                                        && plan.parallel == 1
                                        && plan.pool >= 2
                                        && sync
                                        && i == next
                                        && sent >= 12
                                    {
                                        let mut boost = plan;
                                        boost.parallel = 2;
                                        if let Some(fresh) = Av1::new(w, h, boost) {
                                            *decoder = fresh;
                                            plan = boost;
                                            governor = Governor::new(plan);
                                            promote = false;
                                            eprintln!("av1_parallel_at={i}");
                                        }
                                    }
                                }
                                pending = !decoder.submit(&mut packet)?;
                                if !pending {
                                    i += 1;
                                }
                            }
                            let id = decoder.receive(w, h, &mut cpu.buf, &mut cpu.direct)?;
                            // A buffered OBU may be consumed without displaying a picture.
                            // Retry the held packet once after that progress.
                            if id.is_none() && pending && retried {
                                return None;
                            }
                            retried = pending && id.is_none();
                            if id.is_none() && i == count {
                                return decoder.receive(w, h, &mut cpu.buf, &mut cpu.direct);
                            }
                            Some(id)
                        }
                        Codec::Hevc => None,
                        Codec::Vp9 => {
                            let shown = cpu.decode_vp9(&compressed)?;
                            i += 1;
                            Some(shown.then_some(i - 1))
                        }
                    }) else {
                        return false;
                    };
                    reuse = false;
                    let Some(id) = output else {
                        if i == count {
                            break;
                        }
                        continue;
                    };
                    if id >= count {
                        return false;
                    }
                    if id < from {
                        continue;
                    }
                    if id < next {
                        return false;
                    }
                    next = id + 1;
                    let frame = if split {
                        (id, std::mem::take(&mut cpu.buf), cpu.direct.take(), None)
                    } else {
                        let Some(frame) =
                            cpu.prepare_frame(&mut scalers, target.load(Ordering::Relaxed), id)
                        else {
                            return false;
                        };
                        frame
                    };
                    reuse = true;
                    // The channel synchronizes frame contents. The counter
                    // only guides scheduling and never publishes pixels.
                    buffered.fetch_add(1, Ordering::Relaxed);
                    if tx.send(frame).is_err() {
                        return true;
                    }
                    sent += 1;
                    if sent == plan.prime {
                        let _ = signal.try_send(());
                    }
                    if codec == Codec::Vp9 && i == count {
                        break;
                    }
                }
                if codec == Codec::Av1 {
                    // Avoid releasing a large reference pool during the final
                    // frame upload. Disconnect the video queue before waiting.
                    // A short stream may never fill the startup queue.
                    drop(signal);
                    drop(tx);
                    let _ = finished.recv();
                    eprintln!(
                        "av1_pool={} frame_contexts={} queue={} active_min={} adjustments={}",
                        plan.pool, plan.parallel, depth, governor.lowest, governor.changes
                    );
                }
                true
            })
            .ok()?;
        Some(Worker {
            returned: None,
            ready,
            primed: (codec == Codec::Av1).then_some(primed),
            receive: Some(rx),
            recycle: Some(give),
            join: Some(job),
            scale_job,
            finish: Some(finish),
        })
    }
    pub(super) fn read(
        &mut self,
        f: &mut File,
        index: &Arc<Index>,
        next: &mut usize,
        _buf: &mut Vec<u8>,
        pts: &mut f64,
    ) -> Option<i32> {
        if *next >= index.entries.len() {
            if let Some(w) = self.worker.as_mut() {
                w.finish.take();
            }
            return Some(0);
        }
        #[cfg(windows)]
        if self.try_nv {
            if self.nv.is_none() {
                self.nv = f
                    .try_clone()
                    .ok()
                    .and_then(|file| self.hardware(file, index.clone(), *next));
            }
            if self.nv.as_mut().and_then(|q| q.next(*next)).is_some() {
                *pts = index.seconds(index.entries[*next].tick);
                *next += 1;
                return Some(1);
            }
            // Reconstruct reference pictures in Rust from the preceding keyframe.
            self.nv = None;
            if self.planes.take().is_some() && index.entries[*next].key {
                eprintln!("nvdec_interop=unavailable retry=host");
                return self.read(f, index, next, _buf, pts);
            }
            self.try_nv = false;
        }
        if self.codec == Codec::Hevc {
            return None;
        }
        if self.worker.is_none() {
            self.worker = Some(self.prefetch(f.try_clone().ok()?, index.clone(), *next)?)
        }
        let worker = self.worker.as_mut()?;
        // Step, direct presentation and decode-only callers do not stage.
        // Always return the previous buffer before waiting for a new one.
        worker.resume();
        match worker.receive.as_ref()?.recv() {
            Ok((id, buf, direct, size)) => {
                worker.ready.fetch_sub(1, Ordering::Relaxed);
                self.scaled = size;
                self.direct = direct;
                worker.returned = Some(std::mem::replace(&mut self.buf, buf));
                if self.codec == Codec::Vp9 {
                    worker.resume();
                }
                *pts = index.seconds(index.entries[id].tick);
                *next = id + 1;
                Some(1)
            }
            Err(_) => {
                worker.finish.take();
                let scaled = match worker.scale_job.take() {
                    Some(thread) => thread.join().ok()?,
                    None => true,
                };
                if worker.join.take()?.join().ok()? && scaled {
                    *next = index.entries.len();
                    Some(0)
                } else {
                    None
                }
            }
        }
    }
}
