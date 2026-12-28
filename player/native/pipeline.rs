// The SDL thread owns the displayed frame. The worker moves complete frames
// through a bounded channel and never touches SDL, audio, or FFmpeg.
use super::{avc::Avc, File, Index, Pixels};
use crate::scale420::Scaler;
use rust_h264::decoder::DisplayFrame as Frame;
use std::sync::{
    atomic::{AtomicU32, Ordering},
    mpsc::SyncSender,
};
use std::{
    sync::{
        mpsc::{sync_channel, Receiver},
        Arc,
    },
    thread::{Builder, JoinHandle},
};

type Buffers = Box<[Scaler; 3]>;
enum Picture {
    Original(Frame),
    Scaled(Buffers, u32),
}
impl Picture {
    fn prepare(frame: Frame, size: u32, pool: &Receiver<Buffers>) -> Self {
        if size != 0 {
            let (w, h) = frame.dimensions();
            let (w, h) = (w as usize, h as usize);
            let (dw, dh) = ((size >> 16) as usize, (size & 65535) as usize);
            let (y, u, v) = frame.planes();
            let mut data = pool.try_recv().unwrap_or_default();
            if data[0].plane(y, w, h, dw, dh).is_some()
                && data[1].plane(u, w / 2, h / 2, dw / 2, dh / 2).is_some()
                && data[2].plane(v, w / 2, h / 2, dw / 2, dh / 2).is_some()
            {
                return Self::Scaled(data, size);
            }
        }
        Self::Original(frame)
    }
}

struct Worker {
    rx: Receiver<(usize, Picture)>,
    recycle: SyncSender<Buffers>,
    join: JoinHandle<Box<Avc>>,
    primed: Option<Receiver<()>>,
    first: usize,
}
pub(super) struct Pipeline {
    pub(super) color: (bool, u32),
    core: Option<Box<Avc>>,
    worker: Option<Worker>,
    frame: Option<Picture>,
    target: Arc<AtomicU32>,
    ahead: Option<usize>,
    large: bool,
}
impl Pipeline {
    pub(super) fn new(config: Vec<u8>, w: i32, h: i32) -> Option<Self> {
        let core = Box::new(Avc::new(config, w, h)?);
        let area = w as usize * h as usize;
        // A single 4K picture consumes nearly 12 MiB. One queued
        // picture cannot absorb the decode burst across an IDR. Keep a
        // bounded lead for large frames, using the memory freed by the
        // compact reference tables. Initial presentation is still immediate.
        let budget = if area >= 7_000_000 { 48 } else { 12 };
        let ahead =
            (area >= 640 * 360).then_some((budget * 1024 * 1024 / (area * 3 / 2)).clamp(1, 4));
        Some(Self {
            color: core.color,
            core: Some(core),
            worker: None,
            frame: None,
            target: Arc::new(AtomicU32::new(0)),
            ahead,
            large: area >= 7_000_000,
        })
    }
    // The main thread publishes the current software output size as
    // one value. Each queued picture carries its own size across resizes.
    pub(super) fn set_target(&self, w: i32, h: i32) {
        self.target
            .store(((w as u32) << 16) | h as u32, Ordering::Relaxed);
    }
    pub(super) fn scaled_size(&self) -> Option<(i32, i32)> {
        match self.frame.as_ref()? {
            Picture::Scaled(_, size) => Some(((size >> 16) as i32, (size & 65535) as i32)),
            _ => None,
        }
    }
    pub(super) fn config(&self) -> Option<&[u8]> {
        Some(&self.core.as_ref()?.config)
    }
    fn stop(&mut self) {
        if let Some(Worker { rx, join, .. }) = self.worker.take() {
            drop(rx); // unblock a full queue before joining, including while paused
            self.core = join.join().ok();
        }
        self.frame = None;
    }
    pub(super) fn reset(&mut self, start: usize) {
        self.stop();
        if self.core.as_mut().and_then(|c| c.reset(start)).is_none() {
            self.core = None;
        }
    }
    pub(super) fn read(
        &mut self,
        f: &mut File,
        index: &Arc<Index>,
        next: usize,
        buf: &mut Vec<u8>,
    ) -> Option<()> {
        if let (Some(worker), Some(Picture::Scaled(data, _))) = (&self.worker, self.frame.take()) {
            let _ = worker.recycle.try_send(data);
        }
        if let Some(depth) = self.ahead {
            if self.worker.is_none() {
                let mut file = f.try_clone().ok()?;
                let mut core = self.core.take()?;
                let table = Arc::clone(index);
                let (tx, rx) = sync_channel(depth);
                let (recycle, pool) = sync_channel(depth + 1);
                let target = Arc::clone(&self.target);
                let (signal, primed) = sync_channel(1);
                // The first picture is sent immediately. Do not delay
                // short clips or seek previews waiting for a long lead.
                let lead = if self.large && next == 0 {
                    depth
                } else {
                    depth.min(3)
                };
                let threshold = (next + lead).min(table.entries.len().saturating_sub(1));
                let join = Builder::new()
                    .name("wv-avc".into())
                    .spawn(move || {
                        core.enable_helper();
                        let mut packet = Vec::new();
                        for i in next..table.entries.len() {
                            let Some(frame) =
                                core.read(&mut file, &table, table.entries[i].tick, &mut packet)
                            else {
                                break;
                            };
                            // Release the source frame on its decoding thread.
                            // No SDL resources cross this channel.
                            let image =
                                Picture::prepare(frame, target.load(Ordering::Relaxed), &pool);
                            if tx.send((i, image)).is_err() {
                                break;
                            }
                            if i == threshold {
                                let _ = signal.try_send(());
                            }
                        }
                        core
                    })
                    .ok()?;
                self.worker = Some(Worker {
                    rx,
                    recycle,
                    join,
                    primed: Some(primed),
                    first: next,
                });
            }
            let worker = self.worker.as_mut()?;
            // The first frame is already on screen. Before starting audio,
            // allow a short bounded preroll to absorb keyframe decode spikes.
            if next != worker.first {
                if let Some(primed) = worker.primed.take() {
                    let limit = if self.large && worker.first == 0 {
                        185
                    } else {
                        75
                    };
                    let _ = primed.recv_timeout(std::time::Duration::from_millis(limit));
                }
            }
            let (i, frame) = worker.rx.recv().ok()?;
            if i != next {
                return None;
            }
            self.frame = Some(frame);
        } else {
            self.frame = Some(Picture::Original(self.core.as_mut()?.read(
                f,
                index,
                index.entries[next].tick,
                buf,
            )?));
        }
        Some(())
    }
    pub(super) fn frame(&self) -> Pixels<'_> {
        let f = self.frame.as_ref().expect("frame available after read");
        let (y, u, v) = match f {
            Picture::Original(frame) => frame.planes(),
            Picture::Scaled(data, _) => (data[0].pixels(), data[1].pixels(), data[2].pixels()),
        };
        Pixels::Yuv(y, u, v)
    }
}
impl Drop for Pipeline {
    fn drop(&mut self) {
        self.stop()
    }
}
