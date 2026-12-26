//! One visible picture per indexed MP4, Matroska or WebM temporal unit. Hidden
//! pictures update the DPB in the same command buffer. Unsupported packet
//! layouts return to the software decoder at the preceding keyframe.
use super::{at, web::Codec, File, Index};
mod av1;
mod gpu;
mod h265;
mod vp9;
use gpu::Gpu;

enum Parser {
    Hevc(Box<h265::Parser>),
    Av1(Box<av1::Parser>),
    Vp9(vp9::Parser),
}
pub(crate) struct Stream {
    gpu: Gpu,
    parser: Parser,
    w: u32,
    h: u32,
    depth: usize,
    input: usize,
    visible: Option<usize>,
    pending: Vec<(u64, usize)>,
}
fn load<'a>(file: &mut File, index: &Index, n: usize, buf: &'a mut Vec<u8>) -> Option<&'a [u8]> {
    let e = index.entries.get(n)?;
    if !(1..=16 * 1024 * 1024).contains(&e.size) {
        return None;
    }
    buf.resize(e.size as usize, 0);
    at(file, e.offset, buf)?;
    Some(buf)
}
impl Stream {
    pub(super) fn open(
        c: Codec,
        config: Option<&super::hevc::Config>,
        w: i32,
        h: i32,
        file: &mut File,
        index: &Index,
        buf: &mut Vec<u8>,
    ) -> Option<Self> {
        if w < 128
            || h < 128
            || !super::cinema_size(w as u32, h as u32)
            || !index.entries.first()?.key
        {
            return None;
        }
        let (w, h) = (w as u32, h as u32);
        // Each 8K P010 download needs ~95 MiB. Keep one in flight and
        // a second one ready, plus the actual HEVC reordering window.
        let large = w * h > 16_777_216;
        let depth = if c == Codec::Hevc {
            // Compressed samples arrive in decode order. Keep enough ring slots
            // for forward references, plus two queued transfers where possible.
            let worst = index
                .composition
                .iter()
                .enumerate()
                .filter(|(i, t)| index.entries[*i].tick < **t)
                .map(|(i, t)| {
                    index
                        .entries
                        .partition_point(|e| e.tick < *t)
                        .saturating_sub(i)
                })
                .max()
                .unwrap_or(0);
            if worst > 15 {
                return None;
            }
            if large {
                (worst + 2).clamp(2, 6)
            } else {
                (worst + 2).clamp(4, if w * h >= 4_000_000 { 6 } else { 10 })
            }
        } else if large {
            2
        } else if w * h >= 4_000_000 {
            3
        } else {
            4
        };
        let data = load(file, index, 0, buf)?;
        let (gpu, parser) = match c {
            Codec::Av1 => {
                let (g, p) = av1::Parser::open(data, w, h, depth)?;
                (g, Parser::Av1(p))
            }
            Codec::Vp9 => (
                vp9::Parser::open(data, w, h, depth)?,
                Parser::Vp9(Default::default()),
            ),
            Codec::Hevc => {
                let (g, p) = h265::Parser::open(config?, w, h, depth)?;
                (g, Parser::Hevc(p))
            }
        };
        Some(Self {
            gpu,
            parser,
            w,
            h,
            depth,
            input: 0,
            visible: None,
            pending: Vec::with_capacity(depth),
        })
    }
    pub(super) fn output_from(&self) -> u64 {
        self.gpu.output_from
    }
    pub(super) fn seek(&mut self, n: usize, output_from: u64) -> Option<()> {
        self.gpu.output_from = output_from;
        self.gpu.idle().ok()?;
        self.input = n;
        self.pending.clear();
        self.visible = None;
        match &mut self.parser {
            Parser::Av1(p) => p.reset(),
            Parser::Hevc(p) => p.reset(),
            Parser::Vp9(p) => *p = Default::default(),
        }
        Some(())
    }
    pub(super) fn read(
        &mut self,
        file: &mut File,
        index: &Index,
        n: usize,
        buf: &mut Vec<u8>,
    ) -> Option<()> {
        self.visible = None;
        if self.input < n || self.input > n + self.depth {
            return None;
        }
        let wanted = index.entries.get(n)?.tick;
        while self.input < index.entries.len() && self.pending.len() < self.depth {
            let slot = (0..self.depth).find(|id| !self.pending.iter().any(|&(_, s)| s == *id))?;
            let tick = index
                .composition
                .get(self.input)
                .copied()
                .unwrap_or(index.entries[self.input].tick);
            if tick < wanted || self.pending.iter().any(|&(t, _)| t == tick) {
                return None;
            }
            let data = load(file, index, self.input, buf)?;
            self.gpu.begin(slot, data.len(), tick).ok()?;
            match &mut self.parser {
                Parser::Hevc(p) => p.packet(&mut self.gpu, data)?,
                Parser::Av1(p) => p.packet(&mut self.gpu, data, self.w, self.h)?,
                Parser::Vp9(p) => p.packet(&mut self.gpu, data, self.w, self.h)?,
            }
            self.gpu.finish().ok()?;
            self.pending.push((tick, slot));
            self.input += 1;
        }
        let pos = self.pending.iter().position(|&(tick, _)| tick == wanted)?;
        let (_, slot) = self.pending.swap_remove(pos);
        self.gpu.wait(slot).ok()?;
        self.visible = (wanted >= self.gpu.output_from).then_some(slot);
        Some(())
    }
    pub(crate) fn ten(&self) -> bool {
        self.gpu.ten
    }
    pub(crate) fn color(&self) -> (bool, u32) {
        match &self.parser {
            Parser::Hevc(p) => p.color,
            Parser::Av1(p) => p.color,
            Parser::Vp9(p) => p.color(),
        }
    }
    pub(crate) fn frame(&self) -> Option<&[u8]> {
        let id = self.visible?;
        // Fence completion protects this mapping until the next exclusive read.
        Some(unsafe { self.gpu.output(id) })
    }
}
