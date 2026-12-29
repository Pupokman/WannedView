// Local, indexed video with independent audio/video cursors. Unsupported layouts
// return None before playback.
use super::{mjpeg, qtrle};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};
#[path = "native/ac3.rs"]
mod ac3;
#[path = "native/ac4.rs"]
mod ac4;
#[path = "native/access.rs"]
mod access;
#[path = "native/avc.rs"]
mod avc;
#[path = "native/avi.rs"]
mod avi;
#[path = "native/extra.rs"]
mod extra;
#[cfg(any(test, windows))]
#[path = "native/frame_pipe.rs"]
mod frame_pipe;
#[path = "native/lossless.rs"]
pub(crate) mod lossless;
#[path = "native/packed.rs"]
mod packed;
#[path = "native/aac.rs"]
mod packet_audio;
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
#[path = "native/preview.rs"]
pub(crate) mod preview;
#[path = "native/schedule.rs"]
mod schedule;
#[path = "native/vkweb/mod.rs"]
pub(crate) mod vkweb;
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
// Table counts protect the indexer independently of the size of the film.
// Matroska shares one byte budget across all of its tracks.
const INDEX_BYTES: usize = 384 << 20;
const MAX_INDEX: usize = (96 << 20) / std::mem::size_of::<Entry>();
// 8K UHD, DCI and portrait video. Check the area as well as the pitch
// before constructing a CPU decoder. Vulkan also probes the selected device.
fn cinema_size(w: u32, h: u32) -> bool {
    (2..=8192).contains(&w)
        && (2..=8192).contains(&h)
        && w % 2 == 0
        && h % 2 == 0
        && w * h <= 8192 * 4320
}
#[test]
fn cinema_sizes() {
    for (w, h) in [(3840, 2160), (7680, 4320), (8192, 4320), (4320, 7680)] {
        assert!(cinema_size(w, h));
    }
    for (w, h) in [(0, 0), (8192, 8192), (7679, 4320), (u32::MAX, 2)] {
        assert!(!cinema_size(w, h));
    }
}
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
#[derive(Default, Clone)]
struct Index {
    entries: Vec<Entry>,
    // For AVC and HEVC, the presentation tick of each compressed sample.
    composition: Vec<u64>,
    // MKV TrueHD only. Each word gives the relative packet offset and
    // length in a bounded group. Other codecs need no extra allocation.
    truehd_units: Vec<u32>,
    scale: u32,
    end: u64,
}
impl Index {
    fn add(&mut self, offset: u64, size: u32, duration: u32, key: bool) -> Option<()> {
        self.add_bounded(offset, size, duration, key, MAX_INDEX)
    }
    fn add_bounded(
        &mut self,
        offset: u64,
        size: u32,
        duration: u32,
        key: bool,
        limit: usize,
    ) -> Option<()> {
        if self.entries.len() >= limit || size == 0 || size as usize > MAX_PACKET || duration == 0 {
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
    Extra(extra::Config),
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
    Dolby(ac3::AudioDecoder),
    Lossless(lossless::Reader),
    Opus(Box<opus::Opus>),
    Pcm(packed::Kind),
    Packet(packet_audio::DecoderState),
}
type AudioSpec = (Index, u8, Sound);
#[derive(Default)]
struct Choices {
    declared_audio: bool,
    deferred: Vec<(String, Index)>,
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
    pub(crate) audio_unavailable: bool,
    text: Option<PendingText>,
    pub(crate) total: Option<f64>,
    pending: Option<PendingIndex>,
    pub(crate) audio: Vec<Option<Audio>>,
    pub(crate) labels: Vec<String>,
    pub(crate) subtitles: Vec<(String, std::ffi::CString)>,
}

// tx3g samples may be scattered across a multi-gigabyte MP4.
// Keep their seeks off the playback file and the first-frame path.
struct PendingText {
    rx: std::sync::mpsc::Receiver<(String, std::ffi::CString)>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
}
impl Drop for PendingText {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed)
    }
}
impl PendingText {
    fn start(path: &Path, list: Vec<(String, Index)>) -> Option<Self> {
        let mut file = File::open(path).ok()?;
        let (tx, rx) = std::sync::mpsc::channel();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancel = stop.clone();
        std::thread::Builder::new()
            .name("wv-tx3g".into())
            .spawn(move || {
                for (lang, idx) in list {
                    if let Some(text) = mov::timed_text(&mut file, &idx, &cancel) {
                        if tx.send((lang, text)).is_err() {
                            break;
                        }
                    }
                }
            })
            .ok()?;
        Some(Self { rx, stop })
    }
}
struct PendingIndex {
    percent: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    rx: std::sync::mpsc::Receiver<Option<(Layout, f64)>>,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
}
impl Drop for PendingIndex {
    fn drop(&mut self) {
        self.cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
}
impl PendingIndex {
    fn start(path: &Path, len: u64) -> Option<Self> {
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            mpsc, Arc,
        };
        let mut f = File::open(path).ok()?;
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let percent = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let progress = percent.clone();
        std::thread::Builder::new()
            .name("wv-matroska".into())
            .spawn(move || {
                let done = mkv::scan(&mut f, len, true, |layout, total| {
                    if stop.load(Ordering::Relaxed) {
                        return None;
                    }
                    if let Some(prefix) = layout {
                        tx.send(Some((prefix, total))).ok()?;
                    } else {
                        progress.store((total * 100.) as usize, Ordering::Relaxed);
                    }
                    Some(())
                });
                let _ = tx.send(done.map(|s| (s, 0.)));
            })
            .ok()?;
        Some(Self {
            rx,
            cancel,
            percent,
        })
    }
}
impl Selection {
    pub(crate) fn poll_text(&mut self, subs: &mut Vec<(String, std::ffi::CString)>) -> bool {
        let Some(t) = &self.text else { return false };
        let n = subs.len();
        loop {
            match t.rx.try_recv() {
                Ok(track) => subs.push(track),
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(_) => {
                    self.text = None;
                    break;
                }
            }
        }
        n != subs.len()
    }
    pub(crate) fn progress(&self) -> usize {
        self.pending.as_ref().map_or(100, |s| {
            s.percent.load(std::sync::atomic::Ordering::Relaxed)
        })
    }
    pub(crate) fn indexing(&self) -> bool {
        self.pending.is_some()
    }
    pub(crate) fn extend(
        &mut self,
        video: &mut Video,
        audio: Option<&mut Audio>,
        active: usize,
    ) -> Option<bool> {
        let Some(pending) = &self.pending else {
            return Some(false);
        };
        let mut newest = None;
        loop {
            match pending.rx.try_recv() {
                Ok(Some((layout, seconds))) => {
                    newest = Some((layout, seconds == 0.));
                    if seconds == 0. {
                        break;
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                _ => return None,
            }
        }
        let Some((full, complete)) = newest else {
            return Some(false);
        };
        if full.choices.labels != self.labels
            || full.index.entries.len() < video.index.entries.len()
            || full.index.scale != video.index.scale
        {
            return None;
        }
        let mut indices = full.audio.into_iter().chain(full.choices.more);
        let mut audio = audio;
        for (i, slot) in self.audio.iter_mut().enumerate() {
            let (index, ch, _) = indices.next()?;
            let a = if i == active {
                audio.take()?
            } else {
                slot.as_mut()?
            };
            if index.scale != a.index.scale
                || ch != a.source_channels()
                || index.entries.len() < a.index.entries.len()
            {
                return None;
            }
            a.index = index;
        }
        video.index = full.index.into();
        self.subtitles = full.choices.subtitles;
        if complete {
            self.pending = None;
        }
        Some(true)
    }
}
struct Layout {
    choices: Choices,
    spec: Spec,
    index: Index,
    audio: Option<(Index, u8, Sound)>,
}
enum Decoder {
    Extra(Box<extra::Video>),
    Web(Box<web::Web>),
    Avc(Box<pipeline::Pipeline>),
    Rle(qtrle::Decoder),
    Jpeg(Vec<u8>),
    Bitmap { bytes: usize, flip: bool },
}
pub struct Video {
    pub(crate) vk: Option<vulkan::Stream>,
    pub(crate) vkweb: Option<Box<vkweb::Stream>>,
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
    Pitched([(&'a [u8], usize); 3]),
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
    open_mode(path, false)
}
pub(crate) fn open_mode(
    path: &Path,
    progressive: bool,
) -> Option<(Video, Option<Audio>, Selection)> {
    let mut pending = None;
    let mut total = None;
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if !matches!(
        ext.as_str(),
        "mov" | "qt" | "3gp" | "3g2" | "avi" | "mp4" | "m4v" | "webm" | "mkv" | "ivf"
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
        if let Some(worker) = (progressive && len > 32 * 1024 * 1024)
            .then(|| PendingIndex::start(path, len))
            .flatten()
        {
            let (layout, seconds) = worker.rx.recv().ok()??;
            if seconds > 0. {
                pending = Some(worker);
                total = Some(seconds);
            }
            layout
        } else {
            mkv::parse(&mut file, len)?
        }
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
        Format::Extra(c) => Decoder::Extra(extra::Video::new(c, w, h)?),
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
    let mut subs = choices.subtitles;
    let text = if progressive && !choices.deferred.is_empty() {
        PendingText::start(path, choices.deferred)
    } else {
        for (lang, idx) in choices.deferred {
            if let Some(text) =
                mov::timed_text(&mut file, &idx, &std::sync::atomic::AtomicBool::new(false))
            {
                subs.push((lang, text))
            }
        }
        None
    };
    let mut selection = Selection {
        audio_unavailable: choices.declared_audio && sound.is_none(),
        text,
        pending,
        total,
        labels: choices.labels,
        subtitles: subs,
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
            vkweb: None,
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
    pub(crate) fn name(&self) -> Option<&'static str> {
        match self {
            Track::Video(Video {
                decoder: Decoder::Extra(d),
                ..
            }) => Some(d.name()),
            Track::Audio(Audio {
                coding: Sound::Dolby(d),
                ..
            }) => Some(d.name()),
            Track::Audio(Audio {
                coding: Sound::Lossless(d),
                ..
            }) if d.surround() => Some("Dolby TrueHD"),
            _ => None,
        }
    }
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
                coding: Sound::Packet(a),
                ..
            }) => a.delay(),
            Self::Audio(Audio {
                coding: Sound::Dolby(a),
                ..
            }) => a.delay,
            _ => 0,
        };
        self.index().seconds(self.index().end.saturating_sub(delay))
    }
    pub fn seek(&mut self, t: f64) {
        self.seek_from(t, self.index().near(t), 0)
    }
    // Match the presentation loop's tolerance exactly, including VFR and
    // composition timestamps. The generic seek API still exposes every frame.
    pub(crate) fn seek_playback(&mut self, t: f64) {
        let idx = self.index();
        let tick = idx
            .entries
            .get(
                idx.entries
                    .partition_point(|e| idx.seconds(e.tick) + 0.001 < t),
            )
            .map_or(0, |e| e.tick);
        self.seek_from(t, idx.near(t), tick)
    }
    fn seek_from(&mut self, t: f64, mut i: usize, output_from: u64) {
        match self {
            Self::Video(v) => {
                if matches!(
                    v.decoder,
                    Decoder::Web(_) | Decoder::Extra(_) | Decoder::Rle(_) | Decoder::Avc(_)
                ) {
                    while i > 0 && !v.index.entries[i].key {
                        i -= 1
                    }
                    // Seeking ahead inside the current prediction chain needs
                    // neither a new decoder nor a replay of completed pictures.
                    // A cancelled thumbnail request can have a later cutoff,
                    // in which case advance_output refuses and we rewind.
                    if output_from != 0
                        && i <= v.next
                        && v.index
                            .entries
                            .get(v.next)
                            .is_some_and(|e| e.tick <= output_from)
                        && (v
                            .vkweb
                            .as_mut()
                            .is_some_and(|s| s.advance_output(output_from))
                            || v.vk.as_mut().is_some_and(|s| s.advance_output(output_from)))
                    {
                        return;
                    }
                    if let Some(stream) = &mut v.vkweb {
                        if attempt(|| stream.seek(i, output_from)).is_none() {
                            v.vkweb = None;
                        }
                    }
                    match &mut v.decoder {
                        Decoder::Web(d) => d.reset(),
                        Decoder::Rle(d) => d.reset(),
                        Decoder::Extra(d) => d.reset(i),
                        Decoder::Avc(d) => {
                            if let Some(vk) = &mut v.vk {
                                if attempt(|| vk.seek(i, output_from)).is_none() {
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
                if let Sound::Lossless(codec) = &mut a.coding {
                    a.next = codec.seek(&a.index, t);
                    return;
                }
                if let Sound::Dolby(codec) = &mut a.coding {
                    a.next = codec.seek(&a.index, t);
                    return;
                }
                if let Sound::Opus(codec) = &mut a.coding {
                    a.next = codec.seek(&a.index, t);
                    return;
                }
                if let Sound::Packet(codec) = &mut a.coding {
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
                    if a.skip as u64 * a.alignment() as u64 == a.index.entries[i].size as u64 {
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
    // Pick the fallback matrix from the source, never the scaled window
    // or thumbnail dimensions. Code 2 means unspecified in the bitstream.
    pub(crate) fn color(&self) -> (bool, u32) {
        let (full, matrix) = match &self.decoder {
            Decoder::Avc(d) => d.color,
            _ => self.vkweb.as_ref().map_or((false, 2), |s| s.color()),
        };
        let matrix = match matrix {
            2 if self.h <= 576 => 6,
            2 => 1,
            m => m,
        };
        (full, matrix)
    }
    pub(crate) fn allow_pitched(&mut self) {
        if let Decoder::Web(d) = &mut self.decoder {
            d.pitched = true;
        }
    }
    pub(crate) fn try_vulkan(&mut self) -> bool {
        self.vulkan_output(false)
    }
    pub(crate) fn vulkan_output(&mut self, local: bool) -> bool {
        if let Decoder::Web(d) = &self.decoder {
            self.vkweb = attempt(|| {
                vkweb::Stream::open(
                    local,
                    d.codec,
                    d.hevc.as_ref(),
                    self.w,
                    self.h,
                    &mut self.file,
                    &self.index,
                    &mut self.packet,
                )
            })
            .map(Box::new);
            return self.vkweb.is_some();
        }
        let Decoder::Avc(d) = &self.decoder else {
            return false;
        };
        if local {
            self.vkweb = attempt(|| {
                vkweb::Stream::avc(
                    d.config()?,
                    self.w as u32,
                    self.h as u32,
                    &self.index,
                    d.color,
                )
            })
            .map(Box::new);
            return self.vkweb.is_some();
        }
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
        self.vkweb = None;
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
            // AV1 interop triggered a GPU error on RTX 4090 (621.47).
            // When Vulkan is unavailable, keep AV1 on CPU unless explicitly requested.
            if d.codec == web::Codec::Av1 && std::env::var_os("WV_AV1_NVDEC").is_none() {
                return false;
            }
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
    pub(crate) fn extra_codec(&self) -> bool {
        matches!(self.decoder, Decoder::Extra(_))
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
            Decoder::Extra(d) => d.pixels(),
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
            if let Some(stream) = &mut self.vkweb {
                let Some(e) = self.index.entries.get(self.next) else {
                    return Some(0);
                };
                if attempt(|| stream.read(&mut self.file, &self.index, self.next, &mut self.packet))
                    .is_some()
                {
                    *pts = self.index.seconds(e.tick);
                    self.next += 1;
                    return Some(1);
                }
                // Rebuild the software reference chain at the previous keyframe.
                self.vkweb = None;
                d.reset();
                #[cfg(windows)]
                if d.codec == web::Codec::Hevc {
                    d.accelerate();
                }
                let wanted = self.next;
                while self.next > 0 && !self.index.entries[self.next].key {
                    self.next -= 1;
                }
                while self.next < wanted {
                    if d.read(
                        &mut self.file,
                        &self.index,
                        &mut self.next,
                        &mut self.packet,
                        pts,
                    )? != 1
                    {
                        return None;
                    }
                }
            }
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
            if let Some(vk) = &mut self.vkweb {
                if attempt(|| vk.read(&mut self.file, &self.index, self.next, &mut self.packet))
                    .is_none()
                {
                    #[cfg(test)]
                    eprintln!("AVC device frame failed at {}", self.next);
                    self.recover(self.next, self.next + 1, |_| true)?;
                }
                *pts = self.index.seconds(e.tick);
                self.next += 1;
                return Some(1);
            }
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
        if let Decoder::Extra(d) = &mut self.decoder {
            attempt(|| d.read(&mut self.file, &self.index, self.next, &mut self.packet))?;
            *pts = self.index.seconds(e.tick);
            self.next += 1;
            return Some(1);
        }
        self.packet.resize(e.size as usize, 0);
        at(&mut self.file, e.offset, &mut self.packet)?;
        match &mut self.decoder {
            Decoder::Web(_) | Decoder::Avc(_) | Decoder::Extra(_) => unreachable!(),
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
    fn source_channels(&self) -> u8 {
        if self.surround() {
            2
        } else {
            self.channels
        }
    }
    pub(crate) fn surround(&self) -> bool {
        match &self.coding {
            Sound::Dolby(d) => d.surround(),
            Sound::Lossless(r) => r.surround(),
            _ => false,
        }
    }
    pub(crate) fn set_output(&mut self, ch: u8) {
        if !self.surround() {
            return;
        }
        self.channels = match ch {
            6 | 8 => ch,
            _ => 2,
        };
        match &mut self.coding {
            Sound::Dolby(d) => d.set_output(self.channels),
            _ => {}
        }
    }
    fn alignment(&self) -> u32 {
        match self.coding {
            Sound::Pcm(k) => k.bytes() * self.channels as u32,
            _ => 0,
        }
    }
    pub fn rate(&self) -> i32 {
        self.index.scale as i32
    }
    pub fn samples(&mut self, volume: i32) -> &[u8] {
        if volume == 0 {
            self.buf.fill(0);
            return &self.buf;
        }
        #[cfg(target_endian = "little")]
        if volume != 100 && self.buf.as_ptr().cast::<i16>().is_aligned() && self.buf.len() % 2 == 0
        {
            // The buffer is aligned, contains only complete samples and has
            // no simultaneous views. Every i16 bit pattern is valid.
            let samples = unsafe {
                std::slice::from_raw_parts_mut(
                    self.buf.as_mut_ptr().cast::<i16>(),
                    self.buf.len() / 2,
                )
            };
            crate::pcm16::gain(samples, volume);
            return &self.buf;
        }
        if volume != 100 {
            for word in self.buf.chunks_exact_mut(2) {
                let x = i16::from_le_bytes([word[0], word[1]]);
                word.copy_from_slice(&((x as i32 * volume / 100) as i16).to_ne_bytes())
            }
        }
        &self.buf
    }
    fn read(&mut self, pts: &mut f64) -> Option<i32> {
        if let Sound::Lossless(d) = &mut self.coding {
            return attempt(|| {
                d.read(
                    &mut self.file,
                    &self.index,
                    &mut self.next,
                    self.channels,
                    &mut self.buf,
                    pts,
                )
            });
        }
        if let Sound::Dolby(d) = &mut self.coding {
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
        if let Sound::Packet(d) = &mut self.coding {
            return attempt(|| {
                d.read(
                    &mut self.file,
                    &self.index,
                    &mut self.next,
                    self.channels,
                    &mut self.buf,
                    pts,
                )
            });
        }
        let Some(e) = self.index.entries.get(self.next) else {
            return Some(0);
        };
        let align = self.alignment();
        let offset = self.skip.checked_mul(align)?;
        // Queue at most 2048 sample frames regardless of file chunk size.
        let n = (e.size.checked_sub(offset)? / align).min(2048);
        if n == 0 {
            return None;
        }
        self.buf.resize((n * align) as usize, 0);
        at(&mut self.file, e.offset + offset as u64, &mut self.buf)?;
        if let Sound::Pcm(kind) = self.coding {
            kind.convert(&mut self.buf);
        }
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
