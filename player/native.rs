// Local, indexed video with independent audio/video cursors. Unsupported layouts
// return None before playback.
use super::{mjpeg, qtrle};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};
#[path = "native/aac.rs"]
mod aac;
#[path = "native/access.rs"]
mod access;
#[path = "native/avc.rs"]
mod avc;
#[path = "native/avi.rs"]
mod avi;
#[cfg(any(test, windows))]
#[path = "native/frame_pipe.rs"]
mod frame_pipe;
#[cfg(windows)]
pub(crate) use frame_pipe::GPU_SLOTS;
#[cfg(windows)]
#[path = "native/gpu.rs"]
pub(crate) mod gpu;
#[path = "native/hevc.rs"]
mod hevc;
#[path = "native/ivf.rs"]
mod ivf;
#[path = "native/mkv.rs"]
mod mkv;
#[path = "native/mov.rs"]
mod mov;
#[cfg(windows)]
#[path = "native/nvdec.rs"]
pub(crate) mod nvdec;
#[path = "native/opus.rs"]
mod opus;
#[path = "native/pipeline.rs"]
mod pipeline;
#[path = "native/schedule.rs"]
mod schedule;
#[path = "native/vulkan.rs"]
mod vulkan;
#[path = "native/web.rs"]
mod web;

// SDL audio queues consume interleaved signed little-endian samples.
fn write_pcm(out: &mut Vec<u8>, samples: &[i16]) {
    out.clear();
    #[cfg(target_endian = "little")]
    {
        // SAFETY: initialized i16s have no padding. The immutable byte view
        // covers exactly this slice and expires before the samples are reused.
        let bytes = unsafe {
            std::slice::from_raw_parts(
                samples.as_ptr().cast::<u8>(),
                std::mem::size_of_val(samples),
            )
        };
        out.extend_from_slice(bytes);
    }
    #[cfg(target_endian = "big")]
    for v in samples {
        out.extend_from_slice(&v.to_le_bytes());
    }
}
#[test]
fn pcm_reuse() {
    let mut dst = vec![9; 400];
    let src = [i16::MIN, -1, 0, i16::MAX, 1234];
    write_pcm(&mut dst, &src);
    assert_eq!(
        dst,
        src.into_iter()
            .flat_map(i16::to_le_bytes)
            .collect::<Vec<_>>()
    );
    write_pcm(&mut dst, &[]);
    assert!(dst.is_empty());
}
const MAX_INDEX: usize = 500_000;
const MAX_META: usize = 24 * 1024 * 1024;
const MAX_PACKET: usize = 96 * 1024 * 1024;
fn at(file: &mut (impl Read + Seek), pos: u64, out: &mut [u8]) -> Option<()> {
    file.seek(SeekFrom::Start(pos)).ok()?;
    file.read_exact(out).ok()
}
fn region(file: &mut (impl Read + Seek), pos: u64, n: u64) -> Option<Vec<u8>> {
    if n > MAX_META as u64 {
        return None;
    }
    let mut v = vec![0; n as usize];
    at(file, pos, &mut v)?;
    Some(v)
}
#[derive(Clone, Copy)]
struct Entry {
    offset: u64,
    tick: u64,
    size: u32,
    key: bool,
}
#[derive(Default)]
struct Index {
    entries: Vec<Entry>,
    // For AVC only, the presentation tick of each compressed sample.
    composition: Vec<u64>,
    scale: u32,
    end: u64,
}
impl Index {
    fn add(&mut self, offset: u64, size: u32, duration: u32, key: bool) -> Option<()> {
        if self.entries.len() >= MAX_INDEX
            || size == 0
            || size as usize > MAX_PACKET
            || duration == 0
        {
            return None;
        }
        self.entries.push(Entry {
            offset,
            tick: self.end,
            size,
            key,
        });
        self.end = self.end.checked_add(duration as u64)?;
        Some(())
    }
    fn near(&self, time: f64) -> usize {
        let tick = (time * self.scale as f64).floor() as u64;
        self.entries
            .partition_point(|e| e.tick <= tick)
            .saturating_sub(1)
    }
    fn seconds(&self, t: u64) -> f64 {
        t as f64 / self.scale as f64
    }
}
enum Format {
    Web(web::Codec),
    Hevc(Vec<u8>),
    Avc(Vec<u8>),
    Rle(i32),
    Jpeg,
    Bitmap { bytes: usize, flip: bool },
}
struct Spec {
    w: i32,
    h: i32,
    format: Format,
    aspect: f64,
}
enum Sound {
    Opus(Box<opus::Opus>),
    Pcm(bool),
    Aac(aac::Aac),
}
type AudioSpec = (Index, u8, Sound);
#[derive(Default)]
struct Choices {
    more: Vec<AudioSpec>,
    labels: Vec<String>,
    subtitles: Vec<(String, std::ffi::CString)>,
}
impl Choices {
    fn add(&mut self, first: &mut Option<AudioSpec>, audio: AudioSpec, name: String) {
        if self.labels.len() >= 24
            || audio.0.entries.is_empty()
            || !(8000..=192000).contains(&audio.0.scale)
            || !(1..=2).contains(&audio.1)
        {
            return;
        }
        if first.is_none() {
            *first = Some(audio)
        } else {
            self.more.push(audio)
        }
        self.labels.push(name)
    }
}
#[derive(Default)]
pub(crate) struct Selection {
    pub(crate) audio: Vec<Option<Audio>>,
    pub(crate) labels: Vec<String>,
    pub(crate) subtitles: Vec<(String, std::ffi::CString)>,
}
struct Layout {
    choices: Choices,
    spec: Spec,
    index: Index,
    audio: Option<(Index, u8, Sound)>,
}
enum Decoder {
    Web(Box<web::Web>),
    Avc(Box<pipeline::Pipeline>),
    Rle(qtrle::Decoder),
    Jpeg(Vec<u8>),
    Bitmap { bytes: usize, flip: bool },
}
pub struct Video {
    pub(crate) vk: Option<vulkan::Stream>,
    #[cfg(windows)]
    pub(crate) gpu: Option<gpu::Gpu>,
    file: File,
    index: std::sync::Arc<Index>,
    next: usize,
    packet: Vec<u8>,
    decoder: Decoder,
    pub w: i32,
    pub h: i32,
    pub aspect: f64,
}
pub enum Pixels<'a> {
    Yuv(&'a [u8], &'a [u8], &'a [u8]),
    Rle(&'a [u8], usize),
    Jpeg(&'a [u8]),
    Bitmap(&'a [u8], usize, usize),
}
pub struct Audio {
    file: File,
    index: Index,
    next: usize,
    skip: u32,
    pub channels: u8,
    coding: Sound,
    buf: Vec<u8>,
}
pub enum Track {
    Video(Video),
    Audio(Audio),
}
pub fn open(path: &Path) -> Option<(Video, Option<Audio>)> {
    open_tracks(path).map(|(v, a, _)| (v, a))
}
pub(crate) fn open_tracks(path: &Path) -> Option<(Video, Option<Audio>, Selection)> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if !matches!(
        ext.as_str(),
        "mov" | "qt" | "avi" | "mp4" | "m4v" | "webm" | "mkv" | "ivf"
    ) {
        return None;
    }
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let Layout {
        spec,
        index,
        audio,
        choices,
    } = if ext == "ivf" {
        ivf::parse(&mut file, len)?
    } else if matches!(ext.as_str(), "webm" | "mkv") {
        mkv::parse(&mut file, len)?
    } else if ext == "avi" {
        avi::parse(&mut file, len)?
    } else {
        mov::parse(&mut file, len)?
    };
    let Spec {
        w,
        h,
        format,
        aspect,
    } = spec;
    if !(1..=8192).contains(&w)
        || !(1..=8192).contains(&h)
        || index.scale == 0
        || !index.entries.first()?.key
        || !aspect.is_finite()
        || aspect <= 0.
    {
        return None;
    }
    let decoder = match format {
        Format::Hevc(config) => {
            let mut d = web::Web::new(web::Codec::Hevc, w, h)?;
            d.hevc = Some(hevc::Config::from_hvcc(&config)?);
            Decoder::Web(Box::new(d))
        }
        Format::Web(c) => Decoder::Web(Box::new(web::Web::new(c, w, h)?)),
        Format::Avc(c) => Decoder::Avc(Box::new(pipeline::Pipeline::new(c, w, h)?)),
        Format::Rle(bits) => Decoder::Rle(qtrle::Decoder::new(w, h, bits)?),
        Format::Jpeg => Decoder::Jpeg(Vec::new()),
        Format::Bitmap { bytes, flip } => {
            let pitch = (w as usize * bytes + 3) & !3;
            if index
                .entries
                .iter()
                .any(|e| e.size as usize != pitch * h as usize)
            {
                return None;
            }
            Decoder::Bitmap { bytes, flip }
        }
    };
    let sound = if let Some((index, channels, coding)) = audio {
        if index.entries.is_empty()
            || !(8000..=192000).contains(&index.scale)
            || !(1..=2).contains(&channels)
        {
            return None;
        }
        Some(Audio {
            file: File::open(path).ok()?,
            index,
            channels,
            coding,
            next: 0,
            skip: 0,
            buf: Vec::new(),
        })
    } else {
        None
    };
    let mut selection = Selection {
        labels: choices.labels,
        subtitles: choices.subtitles,
        audio: vec![],
    };
    if sound.is_some() {
        selection.audio.push(None);
        if selection.labels.is_empty() {
            selection.labels.push("PCM".into())
        }
        for (index, channels, coding) in choices.more {
            selection.audio.push(Some(Audio {
                file: File::open(path).ok()?,
                index,
                channels,
                coding,
                next: 0,
                skip: 0,
                buf: vec![],
            }));
        }
    }
    Some((
        Video {
            vk: None,
            #[cfg(windows)]
            gpu: None,
            file,
            index: index.into(),
            next: 0,
            packet: Vec::new(),
            decoder,
            w,
            h,
            aspect,
        },
        sound,
        selection,
    ))
}
impl Track {
    fn index(&self) -> &Index {
        match self {
            Self::Video(v) => &v.index,
            Self::Audio(a) => &a.index,
        }
    }
    pub fn duration(&self) -> f64 {
        let delay = match self {
            Self::Audio(Audio {
                coding: Sound::Opus(a),
                ..
            }) => a.delay,
            Self::Audio(Audio {
                coding: Sound::Aac(a),
                ..
            }) => a.delay(),
            _ => 0,
        };
        self.index().seconds(self.index().end.saturating_sub(delay))
    }
    pub fn seek(&mut self, t: f64) {
        let mut i = self.index().near(t);
        match self {
            Self::Video(v) => {
                if matches!(
                    v.decoder,
                    Decoder::Web(_) | Decoder::Rle(_) | Decoder::Avc(_)
                ) {
                    while i > 0 && !v.index.entries[i].key {
                        i -= 1
                    }
                    match &mut v.decoder {
                        Decoder::Web(d) => d.reset(),
                        Decoder::Rle(d) => d.reset(),
                        Decoder::Avc(d) => {
                            if let Some(vk) = &mut v.vk {
                                if attempt(|| vk.seek(i)).is_none() {
                                    v.vk = None;
                                }
                            }
                            #[cfg(windows)]
                            if v.gpu.as_mut().is_some_and(|g| g.seek(i).is_none()) {
                                v.gpu = None;
                            }
                            d.reset(i);
                        }
                        _ => {}
                    }
                }
                v.next = i;
            }
            Self::Audio(a) => {
                if let Sound::Opus(codec) = &mut a.coding {
                    a.next = codec.seek(&a.index, t);
                    return;
                }
                if let Sound::Aac(codec) = &mut a.coding {
                    a.next = codec.seek(&a.index, t);
                    return;
                }
                let frame = (t * a.index.scale as f64).round() as u64;
                if frame >= a.index.end {
                    a.next = a.index.entries.len();
                    a.skip = 0;
                } else {
                    a.next = i;
                    a.skip = frame.saturating_sub(a.index.entries[i].tick) as u32;
                    if a.skip * 2 * a.channels as u32 == a.index.entries[i].size {
                        a.next += 1;
                        a.skip = 0
                    }
                }
            }
        }
    }
    pub fn read(&mut self, pts: &mut f64) -> i32 {
        match self {
            Self::Video(v) => v.read(pts),
            Self::Audio(a) => a.read(pts),
        }
        .unwrap_or(-1)
    }
}
fn attempt<T>(f: impl FnOnce() -> Option<T>) -> Option<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
        .ok()
        .flatten()
}
impl Video {
    pub(crate) fn try_vulkan(&mut self) -> bool {
        let Decoder::Avc(d) = &self.decoder else {
            return false;
        };
        self.vk = attempt(|| vulkan::Stream::avc(d.config()?, self.w as u32, self.h as u32));
        self.vk.is_some()
    }
    #[cfg(windows)]
    pub(crate) unsafe fn accelerate(
        &mut self,
        device: windows::Win32::Graphics::Direct3D11::ID3D11Device,
    ) {
        if let Decoder::Avc(d) = &self.decoder {
            if let Some(config) = d.config() {
                self.gpu = gpu::Gpu::new(device, config, self.w as u32, self.h as u32);
            }
        }
    }
    // Rebuild the DPB from the nearest sync sample. If a frame is already
    // queued beyond the visible one, retain it for the next upload.
    pub(crate) fn recover(
        &mut self,
        visible: usize,
        end: usize,
        mut present: impl FnMut(Pixels<'_>) -> bool,
    ) -> Option<()> {
        self.vk = None;
        #[cfg(windows)]
        {
            self.gpu = None;
        }
        if visible >= end || end > self.index.entries.len() {
            return None;
        }
        let Decoder::Avc(d) = &mut self.decoder else {
            return None;
        };
        let mut start = visible;
        while start > 0 && !self.index.entries[start].key {
            start -= 1;
        }
        d.reset(start);
        for i in start..end {
            d.read(&mut self.file, &self.index, i, &mut self.packet)?;
            if i == visible && !present(d.frame()) {
                return None;
            }
        }
        Some(())
    }
    pub(crate) fn recover_display(
        &mut self,
        visible: usize,
        present: impl FnMut(Pixels<'_>) -> bool,
    ) -> Option<()> {
        self.recover(visible, self.next, present)
    }

    pub(crate) fn restore_upload(&mut self, present: impl FnMut(Pixels<'_>) -> bool) -> bool {
        self.next
            .checked_sub(1)
            .and_then(|n| self.recover_display(n, present))
            .is_some()
    }
    #[cfg(windows)]
    pub(crate) fn try_nvdec(
        &mut self,
        make: impl FnOnce(i32, i32) -> Option<nvdec::Planes>,
    ) -> bool {
        if let Decoder::Web(d) = &mut self.decoder {
            d.planes = make(self.w, self.h);
            return d.accelerate();
        }
        false
    }
    #[cfg(windows)]
    pub(crate) fn nv_frame(&self) -> Option<&[u8]> {
        if let Decoder::Web(d) = &self.decoder {
            return d.nv_frame();
        }
        None
    }
    pub(crate) fn resume_video(&mut self) {
        if let Decoder::Web(d) = &mut self.decoder {
            d.resume();
        }
    }
    pub(crate) fn prime_video(&mut self) {
        if let Decoder::Web(d) = &mut self.decoder {
            d.prime();
        }
    }
    pub(crate) fn web_kind(&self) -> i32 {
        match &self.decoder {
            Decoder::Web(d) => match d.codec {
                web::Codec::Av1 => 8,
                web::Codec::Vp9 => 9,
                web::Codec::Hevc => 12,
            },
            _ => 0,
        }
    }
    pub fn avc(&self) -> bool {
        matches!(self.decoder, Decoder::Avc(_))
    }
    pub(crate) fn set_software_target(&self, w: i32, h: i32, rgb: bool) {
        if let Decoder::Web(d) = &self.decoder {
            d.set_target(w, h, rgb);
        } else if let Decoder::Avc(d) = &self.decoder {
            d.set_target(w, h);
        }
    }
    pub(crate) fn prepared_size(&self) -> Option<(i32, i32)> {
        if let Decoder::Web(d) = &self.decoder {
            d.scaled_size()
        } else if let Decoder::Avc(d) = &self.decoder {
            d.scaled_size()
        } else {
            None
        }
    }
    pub fn pixels(&self) -> Pixels<'_> {
        match &self.decoder {
            Decoder::Web(d) => d.frame(),
            Decoder::Avc(d) => d.frame(),
            Decoder::Rle(d) => Pixels::Rle(d.pixels(), d.bytes),
            Decoder::Jpeg(p) => Pixels::Jpeg(p),
            Decoder::Bitmap { bytes, .. } => {
                Pixels::Bitmap(&self.packet, *bytes, (self.w as usize * bytes + 3) & !3)
            }
        }
    }
    fn read(&mut self, pts: &mut f64) -> Option<i32> {
        if let Decoder::Web(d) = &mut self.decoder {
            return d.read(
                &mut self.file,
                &self.index,
                &mut self.next,
                &mut self.packet,
                pts,
            );
        }
        let Some(&e) = self.index.entries.get(self.next) else {
            return Some(0);
        };
        if let Decoder::Avc(d) = &mut self.decoder {
            if let Some(vk) = &mut self.vk {
                if attempt(|| vk.read(&mut self.file, &self.index, self.next, &mut self.packet))
                    .is_none()
                {
                    self.recover(self.next, self.next + 1, |_| true)?;
                }
                *pts = self.index.seconds(e.tick);
                self.next += 1;
                return Some(1);
            }
            #[cfg(windows)]
            if let Some(g) = &mut self.gpu {
                if g.read(&mut self.file, &self.index, self.next, &mut self.packet)
                    .is_none()
                {
                    self.recover(self.next, self.next + 1, |_| true)?;
                }
                *pts = self.index.seconds(e.tick);
                self.next += 1;
                return Some(1);
            }
            d.read(&mut self.file, &self.index, self.next, &mut self.packet)?;
            *pts = self.index.seconds(e.tick);
            self.next += 1;
            return Some(1);
        }
        self.packet.resize(e.size as usize, 0);
        at(&mut self.file, e.offset, &mut self.packet)?;
        match &mut self.decoder {
            Decoder::Web(_) | Decoder::Avc(_) => unreachable!(),
            Decoder::Rle(d) => d.decode(&self.packet)?,
            Decoder::Jpeg(p) => {
                if !mjpeg::unpack(&self.packet, self.w, self.h, p) {
                    return None;
                }
            }
            Decoder::Bitmap { bytes, flip } => {
                if *flip {
                    let pitch = (self.w as usize * *bytes + 3) & !3;
                    let mut rows = self.packet.chunks_exact_mut(pitch);
                    for _ in 0..self.h / 2 {
                        rows.next()?.swap_with_slice(rows.next_back()?)
                    }
                }
            }
        }
        *pts = self.index.seconds(e.tick);
        self.next += 1;
        Some(1)
    }
}
impl Audio {
    pub fn rate(&self) -> i32 {
        self.index.scale as i32
    }
    pub fn samples(&mut self, volume: i32) -> &[u8] {
        if matches!(self.coding, Sound::Pcm(true)) || volume != 100 {
            for word in self.buf.chunks_exact_mut(2) {
                let x = if matches!(self.coding, Sound::Pcm(true)) {
                    i16::from_be_bytes([word[0], word[1]])
                } else {
                    i16::from_le_bytes([word[0], word[1]])
                };
                word.copy_from_slice(&((x as i32 * volume / 100) as i16).to_ne_bytes())
            }
        }
        &self.buf
    }
    fn read(&mut self, pts: &mut f64) -> Option<i32> {
        if let Sound::Opus(d) = &mut self.coding {
            return attempt(|| {
                d.read(
                    &mut self.file,
                    &self.index,
                    &mut self.next,
                    &mut self.buf,
                    pts,
                )
            });
        }
        if let Sound::Aac(d) = &mut self.coding {
            return d.read(
                &mut self.file,
                &self.index,
                &mut self.next,
                self.channels,
                &mut self.buf,
                pts,
            );
        }
        let Some(e) = self.index.entries.get(self.next) else {
            return Some(0);
        };
        let align = 2 * self.channels as u32;
        let offset = self.skip * align;
        // Queue at most 2048 sample frames regardless of file chunk size.
        let n = (e.size.checked_sub(offset)? / align).min(2048);
        if n == 0 {
            return None;
        }
        self.buf.resize((n * align) as usize, 0);
        at(&mut self.file, e.offset + offset as u64, &mut self.buf)?;
        *pts = self.index.seconds(e.tick + self.skip as u64);
        self.skip += n;
        if self.skip * align == e.size {
            self.next += 1;
            self.skip = 0
        }
        Some(1)
    }
}

#[cfg(test)]
#[path = "native/tests.rs"]
mod tests;

// In-memory Motion Photo uses the same demux and presentation ordering as
// normal playback, without a temporary file, worker thread or SDL renderer.
pub(crate) struct Motion {
    decoder: avc::Avc,
    index: Index,
    packet: Vec<u8>,
    pos: usize,
    w: i32,
    h: i32,
}
impl Motion {
    pub(crate) fn open(f: &mut (impl Read + Seek), len: u64) -> Option<Self> {
        let Layout {
            spec:
                Spec {
                    format: Format::Avc(c),
                    w,
                    h,
                    ..
                },
            index,
            ..
        } = mov::parse(f, len)?
        else {
            return None;
        };
        if index.scale == 0 || index.end == 0 || !index.entries.first()?.key {
            return None;
        }
        Some(Self {
            decoder: avc::Avc::new(c, w, h)?,
            index,
            pos: 0,
            packet: Vec::new(),
            w,
            h,
        })
    }
    pub(crate) fn info(&self) -> (i32, i32, f64, f64) {
        let d = self.index.seconds(self.index.end);
        (self.w, self.h, self.index.entries.len() as f64 / d, d)
    }
    pub(crate) fn next(
        &mut self,
        f: &mut (impl Read + Seek),
        out: &mut [u8],
    ) -> Result<Option<f64>, ()> {
        let Some(e) = self.index.entries.get(self.pos) else {
            return Ok(None);
        };
        let frame = self
            .decoder
            .read(f, &self.index, e.tick, &mut self.packet)
            .ok_or(())?;
        let (y, u, v) = frame.planes();
        super::yuv::motion(self.w as usize, self.h as usize, y, u, v, out);
        self.pos += 1;
        Ok(Some(self.index.seconds(e.tick)))
    }
}
