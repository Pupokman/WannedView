// The producer creates, uses and destroys its own hardware context. No CUDA
// handles, callback pointers or mapped surfaces can cross the thread boundary.
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::thread::{self, JoinHandle};

pub(super) struct Pipe {
    free: Option<SyncSender<Vec<u8>>>,
    ready: Option<Receiver<(usize, Vec<u8>)>>,
    handle: Option<JoinHandle<()>>,
    current: Option<Vec<u8>>,
    previous: Option<Vec<u8>>,
    slots_only: bool,
}
pub(super) struct Writer {
    slots: Receiver<Vec<u8>>,
    tx: SyncSender<(usize, Vec<u8>)>,
    size: usize,
    id: usize,
    end: usize,
}
impl Writer {
    pub fn acquire(&self) -> Option<Vec<u8>> {
        if self.id >= self.end {
            return None;
        }
        let mut token = self.slots.recv().ok()?;
        token.resize(self.size, 0);
        Some(token)
    }
    pub fn publish(&mut self, bytes: Vec<u8>) -> bool {
        if bytes.len() != self.size
            || self.id >= self.end
            || self.tx.send((self.id, bytes)).is_err()
        {
            return false;
        }
        self.id += 1;
        true
    }
}
impl Pipe {
    #[cfg(test)]
    pub fn spawn<F, D>(from: usize, count: usize, size: usize, init: F) -> Option<Self>
    where
        F: FnOnce() -> Option<D> + Send + 'static,
        D: FnMut(usize, &mut Vec<u8>) -> Option<()> + 'static,
    {
        Self::produce(from, count, size, move |mut writer| {
            let Some(mut decode) = init() else { return };
            for id in from..count {
                let Some(mut buf) = writer.acquire() else {
                    return;
                };
                if decode(id, &mut buf).is_none() || !writer.publish(buf) {
                    break;
                }
            }
        })
    }
    pub fn produce(
        from: usize,
        count: usize,
        size: usize,
        job: impl FnOnce(Writer) + Send + 'static,
    ) -> Option<Self> {
        // One visible frame plus up to two queued frames at UHD. The
        // callback writes directly to recycled storage, no second copy.
        let depth = if size == 1 {
            GPU_SLOTS
        } else {
            (40 * 1024 * 1024 / size.max(1)).clamp(2, 4)
        };
        let (tx, rx) = sync_channel(depth);
        let (free, slots) = sync_channel(depth);
        for slot in 0..depth {
            free.send(if size == 1 {
                vec![slot as u8]
            } else {
                Vec::new()
            })
            .ok()?;
        }
        let handle = thread::Builder::new()
            .name("wv-nvdec".into())
            .spawn(move || {
                job(Writer {
                    slots,
                    tx,
                    size,
                    id: from,
                    end: count,
                })
            })
            .ok()?;
        Some(Self {
            free: Some(free),
            ready: Some(rx),
            handle: Some(handle),
            current: None,
            previous: None,
            slots_only: size == 1,
        })
    }
    pub fn next(&mut self, expected: usize) -> Option<()> {
        // With D3D11 the last visible texture stays protected while a new
        // frame is staged. A paused redraw may still use that texture.
        let old = if self.slots_only {
            std::mem::replace(&mut self.previous, self.current.take())
        } else {
            self.current.take()
        };
        if let Some(old) = old {
            // The last frames can be ready even after the producer exits.
            let _ = self.free.as_ref()?.send(old);
        }
        let (id, bytes) = self.ready.as_ref()?.recv().ok()?;
        if id != expected {
            return None;
        }
        self.current = Some(bytes);
        Some(())
    }
    pub fn frame(&self) -> Option<&[u8]> {
        self.current.as_deref()
    }
}
impl Drop for Pipe {
    fn drop(&mut self) {
        self.ready.take();
        self.free.take();
        if let Some(t) = self.handle.take() {
            let _ = t.join();
        }
    }
}

// Visible, staged and one being filled by the GPU producer.
pub(crate) const GPU_SLOTS: usize = 3;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn queued_last_frame_and_seek() {
        for start in [0, 7, 39] {
            let mut q = Pipe::spawn(start, 40, 96, || {
                Some(|i, buf: &mut Vec<u8>| {
                    buf.fill(i as u8);
                    Some(())
                })
            })
            .unwrap();
            for i in start..40 {
                q.next(i).unwrap();
                assert_eq!(q.frame(), Some([i as u8; 96].as_slice()));
            }
            assert!(q.next(40).is_none());
        }
    }
    #[test]
    fn failure_and_close_with_full_queue() {
        let mut q = Pipe::spawn(2, 50, 96, || {
            Some(|i, _: &mut Vec<u8>| (i < 8).then_some(()))
        })
        .unwrap();
        for i in 2..8 {
            q.next(i).unwrap();
        }
        assert!(q.next(8).is_none());
        assert!(q.frame().is_none());
        let mut q = Pipe::spawn(0, 200, 64, || Some(|_, _: &mut Vec<u8>| Some(()))).unwrap();
        q.next(0).unwrap();
        drop(q);
    }
}

#[test]
fn held_slots_never_reused() {
    let mut pipe = Pipe::spawn(0, 60, 1, || {
        Some(|_, b: &mut Vec<u8>| ((b[0] as usize) < GPU_SLOTS).then_some(()))
    })
    .unwrap();
    let mut last = None;
    let mut older = None;
    for n in 0..60 {
        pipe.next(n).unwrap();
        let id = pipe.frame().unwrap()[0];
        assert_ne!(last, Some(id));
        assert_ne!(older, Some(id));
        older = last;
        last = Some(id);
    }
}
