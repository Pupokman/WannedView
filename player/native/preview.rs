//! Independent, lazy thumbnail decoding. Share only immutable packet offsets.
//! File::try_clone would share the playback cursor on Windows and Linux.
use super::*;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    mpsc, Arc,
};
use std::time::Duration;
use tiny_skia::Pixmap;

pub(crate) struct Source {
    file: File,
    index: Arc<Index>,
    w: i32,
    h: i32,
    aspect: f64,
    format: Format,
    hevc: Option<hevc::Config>,
    hardware: bool,
}
impl Video {
    pub(crate) fn preview_source(&self, path: &Path) -> Option<Source> {
        let mut hevc = None;
        let format = match &self.decoder {
            Decoder::Web(d) => {
                hevc = d.hevc.clone();
                Format::Web(d.codec)
            }
            Decoder::Avc(d) => Format::Avc(d.config()?.to_vec()),
            Decoder::Extra(d) => Format::Extra(d.config.clone()),
            Decoder::Jpeg(_) => Format::Jpeg,
            Decoder::Bitmap { bytes, flip } => Format::Bitmap {
                bytes: *bytes,
                flip: *flip,
            },
            Decoder::Rle(d) => Format::Rle((d.bytes * 8) as i32),
        };
        Some(Source {
            file: File::open(path).ok()?,
            index: self.index.clone(),
            w: self.w,
            h: self.h,
            aspect: self.aspect,
            format,
            hevc,
            hardware: self.vk.is_some() || self.vkweb.is_some(),
        })
    }
}
impl Source {
    fn open(self) -> Option<Track> {
        let Self {
            file,
            index,
            w,
            h,
            aspect,
            format,
            hevc,
            hardware,
        } = self;
        let decoder = match format {
            Format::Web(c) => {
                let mut d = web::Web::new(c, w, h)?;
                d.hevc = hevc;
                Decoder::Web(Box::new(d))
            }
            Format::Avc(c) => Decoder::Avc(Box::new(pipeline::Pipeline::new(c, w, h)?)),
            Format::Rle(bits) => Decoder::Rle(qtrle::Decoder::new(w, h, bits)?),
            Format::Extra(c) => Decoder::Extra(extra::Video::new(c, w, h)?),
            Format::Jpeg => Decoder::Jpeg(vec![]),
            Format::Bitmap { bytes, flip } => Decoder::Bitmap { bytes, flip },
            Format::Hevc(_) => return None,
        };
        let mut video = Video {
            file,
            index,
            w,
            h,
            aspect,
            decoder,
            vk: None,
            vkweb: None,
            #[cfg(windows)]
            gpu: None,
            next: 0,
            packet: Vec::new(),
        };
        let hw = hardware && video.try_vulkan();
        #[cfg(windows)]
        if !hw && video.web_kind() == 12 {
            video.try_nvdec(|_, _| None);
        }
        if !hw {
            video.set_software_target(224, 126, false);
        }
        Some(Track::Video(video))
    }
}
fn yuv(y: u8, u: u8, v: u8, full: bool, matrix: u32) -> [u8; 3] {
    let y = if full {
        y as f32
    } else {
        (y as f32 - 16.) * (255. / 219.)
    };
    let scale = if full { 1. } else { 255. / 224. };
    let (u, v) = ((u as f32 - 128.) * scale, (v as f32 - 128.) * scale);
    let (rv, gu, gv, bu) = match matrix {
        5 | 6 => (1.402, 0.344136, 0.714136, 1.772),
        9 => (1.4746, 0.16455, 0.57135, 1.8814),
        _ => (1.5748, 0.187324, 0.468124, 1.8556),
    };
    [
        (y + rv * v) as u8,
        (y - gu * u - gv * v) as u8,
        (y + bu * u) as u8,
    ]
}
fn thumbnail(video: &Video) -> Option<Pixmap> {
    let (w, h) = video.prepared_size().unwrap_or((video.w, video.h));
    let (w, h) = (w as usize, h as usize);
    let (dw, dh) = if video.aspect >= 16. / 9. {
        (224, (224. / video.aspect).round().max(1.) as usize)
    } else {
        ((126. * video.aspect).round().max(1.) as usize, 126)
    };
    let mut image = Pixmap::new(dw as u32, dh as u32)?;
    let nv = video
        .vkweb
        .as_ref()
        .and_then(|s| s.frame())
        .or_else(|| video.vk.as_ref()?.current.as_ref().map(|f| &f.frame[..]));
    #[cfg(windows)]
    let nv = nv.or_else(|| video.nv_frame());
    let stride = if video.vkweb.as_ref().is_some_and(|s| s.ten()) {
        2
    } else {
        1
    };
    let (full, matrix) = video
        .vkweb
        .as_ref()
        .map_or((false, if h <= 576 { 6 } else { 1 }), |s| s.color());
    let pixels = nv.is_none().then(|| video.pixels());
    let sample = |x: usize, y: usize| -> Option<[u8; 3]> {
        if let Some(p) = nv {
            let l = (y * w + x + 1) * stride - 1;
            let c = ((h + y / 2) * w + (x & !1) + 1) * stride - 1;
            return Some(yuv(
                *p.get(l)?,
                *p.get(c)?,
                *p.get(c + stride)?,
                full,
                matrix,
            ));
        }
        Some(match pixels.as_ref()? {
            Pixels::Yuv(a, b, c) => {
                let i = (y / 2) * w.div_ceil(2) + x / 2;
                yuv(*a.get(y * w + x)?, *b.get(i)?, *c.get(i)?, full, matrix)
            }
            Pixels::Pitched([(a, sa), (b, sb), (c, sc)]) => yuv(
                *a.get(y * sa + x)?,
                *b.get(y / 2 * sb + x / 2)?,
                *c.get(y / 2 * sc + x / 2)?,
                full,
                matrix,
            ),
            Pixels::Jpeg(p) => p.get((y * w + x) * 4..)?.get(..3)?.try_into().ok()?,
            Pixels::Bitmap(p, b, row) => {
                let px = p.get(y * row + x * b..)?.get(..3)?;
                [px[2], px[1], px[0]]
            }
            Pixels::Rle(p, b) => {
                let px = p.get((y * w + x) * b..)?.get(..*b)?;
                if *b == 2 {
                    let z = u16::from_ne_bytes([px[0], px[1]]);
                    [
                        ((z >> 10) & 31) as u8 * 8,
                        ((z >> 5) & 31) as u8 * 8,
                        (z & 31) as u8 * 8,
                    ]
                } else {
                    px[b - 3..].try_into().ok()?
                }
            }
        })
    };
    for (i, out) in image.data_mut().chunks_exact_mut(4).enumerate() {
        let (x, y) = (i % dw, i / dw);
        let mut sum = [0u16; 3];
        for dy in [1, 3] {
            for dx in [1, 3] {
                let pixel = sample((4 * x + dx) * w / (4 * dw), (4 * y + dy) * h / (4 * dh))?;
                for j in 0..3 {
                    sum[j] += pixel[j] as u16;
                }
            }
        }
        for j in 0..3 {
            out[j] = ((sum[j] + 2) / 4) as u8;
        }
        out[3] = 255;
    }
    Some(image)
}

const NONE: usize = usize::MAX;
const STOP: usize = NONE - 1;
struct Worker {
    wanted: Arc<AtomicUsize>,
    signal: mpsc::SyncSender<()>,
    frames: mpsc::Receiver<(usize, Option<Pixmap>)>,
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.wanted.store(STOP, Ordering::Release);
        let _ = self.signal.try_send(());
    }
}
impl Worker {
    fn start(src: Source) -> Option<Self> {
        let wanted = Arc::new(AtomicUsize::new(NONE));
        let request = wanted.clone();
        let (signal, rx) = mpsc::sync_channel(1);
        let (tx, frames) = mpsc::sync_channel(2);
        std::thread::Builder::new()
            .name("wv-thumbnail".into())
            .stack_size(4 << 20)
            .spawn(move || {
                let mut source = Some(src);
                let mut reader = None;
                while rx.recv().is_ok() {
                    let n = request.load(Ordering::Acquire);
                    if n == STOP {
                        break;
                    }
                    if n == NONE {
                        continue;
                    }
                    std::thread::sleep(Duration::from_millis(22));
                    if request.load(Ordering::Acquire) != n {
                        continue;
                    }
                    let frame = attempt(|| {
                        if reader.is_none() {
                            reader = Some(source.take()?.open()?);
                        }
                        let track = reader.as_mut()?;
                        let Track::Video(v) = track else {
                            return None;
                        };
                        let entry = v.index.entries.get(n)?;
                        let seconds = v.index.seconds(entry.tick);
                        // A previous hover may have been cancelled inside a GOP.
                        // Rewind if its readback threshold would hide this request.
                        if n < v.next
                            || v.vk.as_ref().is_some_and(|s| entry.tick < s.output_from)
                            || v.vkweb
                                .as_ref()
                                .is_some_and(|s| entry.tick < s.output_from())
                            || (v.next < n && v.index.entries[v.next + 1..=n].iter().any(|e| e.key))
                        {
                            let tick = entry.tick;
                            track.seek_from(seconds, n, tick);
                        }
                        let Track::Video(v) = track else {
                            return None;
                        };
                        while v.next <= n {
                            if request.load(Ordering::Acquire) != n {
                                return None;
                            }
                            if v.read(&mut 0.)? != 1 {
                                return None;
                            }
                        }
                        thumbnail(v)
                    });
                    if request.load(Ordering::Acquire) == n && tx.send((n, frame)).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Self {
            wanted,
            signal,
            frames,
        })
    }
}
pub(crate) struct Thumbnails {
    source: Option<Source>,
    index: Arc<Index>,
    worker: Option<Worker>,
    cache: std::collections::VecDeque<(usize, Pixmap)>,
    pub(crate) current: Option<usize>,
    pub(crate) pending: bool,
}
impl Thumbnails {
    pub(crate) fn new(source: Source) -> Self {
        Self {
            index: source.index.clone(),
            source: Some(source),
            worker: None,
            cache: Default::default(),
            current: None,
            pending: false,
        }
    }
    pub(crate) fn image(&self) -> Option<&Pixmap> {
        let id = self.current?;
        self.cache.iter().find(|(i, _)| *i == id).map(|(_, p)| p)
    }
    pub(crate) fn update(&mut self, seconds: Option<f64>) -> bool {
        let next = seconds.map(|x| self.index.near(x));
        let mut dirty = false;
        if let Some(w) = &self.worker {
            while let Ok((id, pic)) = w.frames.try_recv() {
                if Some(id) == self.current {
                    self.pending = false;
                    dirty = true;
                }
                if let Some(pic) = pic {
                    if self.cache.len() == 36 {
                        self.cache.pop_back();
                    }
                    self.cache.push_front((id, pic));
                }
            }
        }
        if self.current != next {
            self.current = next;
            self.pending = next.is_some() && self.image().is_none();
            if self.pending && self.worker.is_none() {
                self.worker = self.source.take().and_then(Worker::start);
            }
            if let Some(worker) = &self.worker {
                worker.wanted.store(
                    if self.pending { next.unwrap() } else { NONE },
                    Ordering::Release,
                );
                if self.pending {
                    let _ = worker.signal.try_send(());
                }
            } else {
                self.pending = false;
            }
            dirty = true;
        }
        dirty
    }
}
