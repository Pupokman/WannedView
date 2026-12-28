//! One visible picture per indexed MP4, Matroska or WebM temporal unit. Hidden
//! pictures update the DPB in the same command buffer. Unsupported packet
//! layouts return to the software decoder at the preceding keyframe.
use super::{at, web::Codec, File, Index};
mod av1;
mod gpu;
mod h265;
mod vp9;
use gpu::Gpu;
pub(crate) use gpu::{prepare_display, Context, DisplayLifetime, Frame};
use std::rc::Rc;

enum Parser {
    Avc(Box<gpu_video::avc::Parser>, (bool, u32)),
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
    pub(super) fn avc(
        config: &[u8],
        w: u32,
        h: u32,
        index: &Index,
        color: (bool, u32),
    ) -> Option<Self> {
        if !super::cinema_size(w, h) || !index.entries.first()?.key {
            return None;
        }
        let cfg = rust_h264::nal::parse_avcc_config(config).ok()?;
        let sps = rust_h264::sps::parse_sps(&cfg.sps_nals.first()?.rbsp).ok()?;
        if sps.width() != w
            || sps.height() != h
            || sps.frame_crop_top_offset != 0
            || sps.frame_crop_left_offset != 0
        {
            return None;
        }
        let parser = Box::new(gpu_video::avc::Parser::new(config)?);
        let headers = parser.parameters();
        // A full ring must always include the earliest B picture.
        // Leave one transfer in flight beyond the reorder window.
        let depth = (reorder_depth(index)? + 2).max(4);
        let mut gpu = unsafe {
            Gpu::new(
                (sps.pic_width_in_mbs_minus1 + 1) * 16,
                (sps.pic_height_in_map_units_minus1 + 1) * 16,
                false,
                gpu::Headers::Avc {
                    profile: sps.profile_idc.into(),
                    refs: sps.max_num_ref_frames,
                    params: &headers,
                },
                depth,
                true,
            )
        }
        .map_err(|e| {
            #[cfg(test)]
            eprintln!("Vulkan AVC init: {e:?}");
            let _ = e;
        })
        .ok()?;
        gpu.visible_size(w, h)?;
        Some(Self {
            gpu,
            parser: Parser::Avc(parser, color),
            w,
            h,
            depth,
            input: 0,
            visible: None,
            pending: Vec::with_capacity(depth),
        })
    }
    pub(super) fn open(
        local: bool,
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
        // Each 8K P010 slot needs ~95 MiB. HEVC needs extra reorder space.
        // On device, a third AV1 slot keeps the decode queue fed at 8K.
        let large = w * h > 16_777_216;
        let depth = if c == Codec::Hevc {
            // Compressed samples arrive in decode order. Keep enough ring slots
            // for forward references, plus two queued transfers where possible.
            let worst = reorder_depth(index)?;
            if large {
                (worst + 2).clamp(2, 6)
            } else {
                (worst + 2).clamp(4, if w * h >= 4_000_000 { 6 } else { 10 })
            }
        } else if large && !(local && c == Codec::Av1) {
            2
        } else if w * h >= 4_000_000 {
            3
        } else {
            4
        };
        let (gpu, parser) = match c {
            Codec::Av1 => {
                let (g, p) = av1::Parser::open(load(file, index, 0, buf)?, w, h, depth, local)?;
                (g, Parser::Av1(p))
            }
            Codec::Vp9 => (
                vp9::Parser::open(load(file, index, 0, buf)?, w, h, depth, local)?,
                Parser::Vp9(Default::default()),
            ),
            Codec::Hevc => {
                let (g, p) = h265::Parser::open(config?, w, h, depth, local)?;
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
    pub(super) fn advance_output(&mut self, pts: u64) -> bool {
        if pts < self.gpu.output_from {
            return false;
        }
        self.visible = None;
        self.gpu.output_from = pts;
        true
    }
    pub(super) fn seek(&mut self, n: usize, output_from: u64) -> Option<()> {
        self.gpu.output_from = output_from;
        self.gpu.idle().ok()?;
        self.input = n;
        self.pending.clear();
        self.visible = None;
        match &mut self.parser {
            Parser::Avc(p, _) => p.reset()?,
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
            // Stop at the seek target, but never starve an earlier B picture
            // that follows it in decode order. Refill on the next display tick.
            if self.gpu.output_from != 0
                && wanted <= self.gpu.output_from
                && self.pending.iter().any(|&(t, _)| t == self.gpu.output_from)
                && self.pending.iter().any(|&(t, _)| t == wanted)
            {
                break;
            }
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
            // AVC converts length-prefixed samples to Annex B. Reserve the
            // final size, including all start codes, before mapping input.
            if let Parser::Avc(p, _) = &mut self.parser {
                let picture = p.packet(data, tick)?;
                self.gpu.begin(slot, picture.data.len(), tick).ok()?;
                self.gpu.decode_avc(&picture)?;
            } else {
                self.gpu.begin(slot, data.len(), tick).ok()?;
                match &mut self.parser {
                    Parser::Hevc(p) => p.packet(&mut self.gpu, data)?,
                    Parser::Av1(p) => p.packet(&mut self.gpu, data, self.w, self.h)?,
                    Parser::Vp9(p) => p.packet(&mut self.gpu, data, self.w, self.h)?,
                    Parser::Avc(..) => unreachable!(),
                }
            }
            self.gpu.finish().ok()?;
            self.pending.push((tick, slot));
            self.input += 1;
            // Let presentation submit immediately instead of waiting behind
            // all the initial transfers on the shared graphics queue.
            if n == 0 && tick == wanted && self.gpu.output_from == 0 && self.gpu.context().is_some()
            {
                break;
            }
        }
        let pos = self.pending.iter().position(|&(tick, _)| tick == wanted)?;
        let (_, slot) = self.pending.swap_remove(pos);
        self.gpu.wait(slot).ok()?;
        self.visible = (wanted >= self.gpu.output_from).then_some(slot);
        Some(())
    }
    pub(crate) fn context(&self) -> Option<Rc<Context>> {
        self.gpu.context()
    }
    pub(crate) fn local_frame(&self) -> Option<Rc<Frame>> {
        self.gpu.local_frame(self.visible?)
    }
    pub(crate) fn ten(&self) -> bool {
        self.gpu.ten
    }
    pub(crate) fn color(&self) -> (bool, u32) {
        match &self.parser {
            Parser::Avc(_, color) => *color,
            Parser::Hevc(p) => p.color,
            Parser::Av1(p) => p.color,
            Parser::Vp9(p) => p.color(),
        }
    }
    pub(crate) fn frame(&self) -> Option<&[u8]> {
        let id = self.visible?;
        // Fence completion protects this mapping until the next exclusive read.
        unsafe { self.gpu.output(id) }
    }
}

// Bound displacement in both directions. A B picture can arrive later
// in decode order than its display position. Only extend the bound when
// a new maximum is encountered, so the whole scan stays linear.
fn reorder_depth(index: &Index) -> Option<usize> {
    let mut lead = 0;
    for (i, &tick) in index.composition.iter().enumerate() {
        while index.entries.get(i + lead).is_some_and(|e| e.tick < tick)
            || i.checked_sub(lead)
                .and_then(|j| index.entries.get(j))
                .is_some_and(|e| e.tick > tick)
        {
            lead += 1;
            if lead > 15 {
                return None;
            }
        }
    }
    Some(lead)
}

#[test]
fn composition_lead_matches_sorted_search() {
    let mut index = Index::default();
    for i in 0..128 {
        index.add(0, 1, 1 + i % 5, i == 0).unwrap();
    }
    for group in 1..=18 {
        index.composition = index.entries.iter().map(|e| e.tick).collect();
        for g in index.composition.chunks_mut(group) {
            g.rotate_right(1);
        }
        let lead = index
            .composition
            .iter()
            .enumerate()
            .map(|(i, &pts)| index.entries.partition_point(|e| e.tick < pts).abs_diff(i))
            .max()
            .unwrap();
        assert_eq!(reorder_depth(&index), (lead <= 15).then_some(lead));
        for chunk in index.composition.chunks_mut(group) {
            chunk.rotate_left(1);
            chunk.rotate_left(1);
        }
        assert_eq!(reorder_depth(&index), (lead <= 15).then_some(lead));
    }
}
