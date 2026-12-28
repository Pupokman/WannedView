// MP4 sample order is decode order. Use ctts to request just enough
// samples for the next presentation time, even at the start of a long GOP.
use super::*;
use rust_h264::{
    decoder::{Decoder, DisplayFrame as Frame, Disposable, DisposableWorker},
    nal::{parse_avcc, parse_avcc_config, NalUnitType},
    sps::parse_sps,
};

use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
type Reply = Receiver<Option<Frame>>;
enum Output {
    Done(Frame),
    Running(Reply),
}
struct Helper {
    tx: Option<SyncSender<(Disposable, SyncSender<Option<Frame>>)>>,
    join: Option<std::thread::JoinHandle<()>>,
}
impl Helper {
    fn start() -> Option<Self> {
        let (tx, rx) = sync_channel::<(Disposable, SyncSender<Option<Frame>>)>(1);
        let join = std::thread::Builder::new()
            .name("wv-nonref".into())
            .spawn(move || {
                let mut worker = DisposableWorker::default();
                while let Ok((job, reply)) = rx.recv() {
                    let _ = reply.send(worker.decode(job).ok().map(Frame::from));
                }
            })
            .ok()?;
        Some(Self {
            tx: Some(tx),
            join: Some(join),
        })
    }
    fn submit(&self, job: Disposable) -> Option<Output> {
        let (reply, rx) = sync_channel(1);
        self.tx.as_ref()?.send((job, reply)).ok()?;
        Some(Output::Running(rx))
    }
}
impl Drop for Helper {
    fn drop(&mut self) {
        drop(self.tx.take());
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

pub(super) struct Avc {
    pub(super) config: Vec<u8>,
    pub(super) color: (bool, u32),
    width: usize,
    height: usize,
    length: usize,
    decoder: Decoder,
    ready: Vec<(u64, Output)>,
    helper: Option<Helper>,
    parallel: bool,

    input: usize,
}
impl Avc {
    pub(super) fn new(config: Vec<u8>, w: i32, h: i32) -> Option<Self> {
        if !cinema_size(w as u32, h as u32) || config.len() > 65535 {
            return None;
        }
        let mut s = Self {
            config,
            color: (false, 2),
            width: w as usize,
            height: h as usize,
            length: 0,
            decoder: Decoder::new(),
            ready: Vec::new(),
            helper: None,
            parallel: false,

            input: 0,
        };
        s.reset(0)?;
        Some(s)
    }
    pub(super) fn enable_helper(&mut self) {
        self.parallel = self.width * self.height >= 7_000_000
            && std::thread::available_parallelism().is_ok_and(|n| n.get() >= 3);
    }
    pub(super) fn reset(&mut self, start: usize) -> Option<()> {
        self.input = start;

        self.ready.clear();
        self.helper = None;
        let c = parse_avcc_config(&self.config).ok()?;
        if c.sps_nals.len() != 1
            || c.pps_nals.len() != 1
            || c.sps_nals[0].nal_unit_type != NalUnitType::Sps
            || c.pps_nals[0].nal_unit_type != NalUnitType::Pps
        {
            return None;
        }
        let s = parse_sps(&c.sps_nals[0].rbsp).ok()?;
        if !matches!(s.profile_idc, 66 | 77 | 100)
            || s.chroma_format_idc != 1
            || s.bit_depth_luma_minus8 != 0
            || s.bit_depth_chroma_minus8 != 0
            || !s.frame_mbs_only_flag
            || s.pic_width_in_mbs_minus1 >= 512
            || s.pic_height_in_map_units_minus1 >= 512
            || (s.pic_width_in_mbs_minus1 + 1) * (s.pic_height_in_map_units_minus1 + 1) > 512 * 270
            || s.width() as usize != self.width
            || s.height() as usize != self.height
            || s.max_num_ref_frames > 16
            || s.max_num_reorder_frames.is_some_and(|n| n > 16)
        {
            return None;
        }
        self.length = c.length_size;
        self.color = (s.video_full_range_flag, s.matrix_coefficients.into());
        self.decoder = Decoder::new();
        for nal in c.sps_nals.iter().chain(&c.pps_nals) {
            self.decoder.decode_nal(nal).ok()?;
        }
        Some(())
    }
    fn advance(
        &mut self,
        f: &mut (impl Read + Seek),
        index: &Index,
        buf: &mut Vec<u8>,
    ) -> Option<()> {
        let e = index.entries.get(self.input)?;
        if e.size > 16 * 1024 * 1024 || self.ready.len() >= 17 {
            return None;
        }
        let pts = index.composition.get(self.input).copied().unwrap_or(e.tick);
        buf.resize(e.size as usize, 0);
        at(f, e.offset, buf)?;
        let mut slices = 0;
        let mut disposable = false;
        visit_nals(buf, self.length, e.key, &self.config, |n| {
            if matches!(n[0] & 31, 1 | 5) {
                slices += 1;
                disposable = n[0] & 127 == 1;
            }
        })?;
        let nals = parse_avcc(buf, self.length);
        let mut coded = nals
            .iter()
            .filter(|n| matches!(n.nal_unit_type, NalUnitType::Slice | NalUnitType::SliceIdr));
        let offload = self.parallel
            && slices == 1
            && disposable
            && self
                .ready
                .iter()
                .filter(|(_, o)| matches!(o, Output::Running(_)))
                .count()
                < 2;
        if offload && self.helper.is_none() {
            self.helper = Helper::start();
            self.parallel = self.helper.is_some();
        }
        let output = if offload && self.helper.is_some() {
            let job = self.decoder.plan_disposable(coded.next()?).ok()?;
            self.helper.as_ref()?.submit(job)?
        } else {
            for nal in coded {
                if self.decoder.decode_sample_nal(nal).ok()?.is_some() {
                    return None;
                }
            }
            Output::Done(self.decoder.flush_display()?)
        };
        self.ready.push((pts, output));
        self.input += 1;
        Some(())
    }
    pub(super) fn read(
        &mut self,
        f: &mut (impl Read + Seek),
        index: &Index,
        wanted: u64,
        buf: &mut Vec<u8>,
    ) -> Option<Frame> {
        let frame = loop {
            if let Some(i) = self.ready.iter().position(|(t, _)| *t == wanted) {
                // Overlap reconstruction with at most one extra MP4 access unit.
                // Keep every result tagged by composition time, even across IDRs.
                if matches!(self.ready[i].1, Output::Running(_))
                    && self.input < index.entries.len()
                    && self.ready.len() < 4
                {
                    self.advance(f, index, buf)?;
                }
                break match self.ready.swap_remove(i).1 {
                    Output::Done(frame) => frame,
                    Output::Running(rx) => rx.recv().ok()??,
                };
            }
            self.advance(f, index, buf)?;
            if self.ready.last()?.0 < wanted {
                return None;
            }
        };
        let n = self.width * self.height;
        let (y, u, v) = frame.planes();
        if frame.dimensions() != (self.width as u32, self.height as u32)
            || y.len() != n
            || u.len() != n / 4
            || v.len() != n / 4
        {
            return None;
        }
        Some(frame)
    }
}

// Shared by software decode and the Windows Annex B packet writer.
pub(super) fn visit_nals(
    data: &[u8],
    length: usize,
    key: bool,
    config: &[u8],
    mut visit: impl FnMut(&[u8]),
) -> Option<()> {
    if !(1..=4).contains(&length) {
        return None;
    }
    // parse_avcc tolerates partial input. Require a complete access unit
    // and cap the NAL count before allowing any allocations in the parser.
    let mut p = data;
    let mut slices = false;
    let mut count = 0;
    while !p.is_empty() {
        count += 1;
        if count > 1024 {
            return None;
        }
        let len = p
            .get(..length)?
            .iter()
            .fold(0usize, |n, b| (n << 8) | *b as usize);
        let nal = p.get(length..length + len)?;
        let head = *nal.first()?;
        if head & 128 != 0 {
            return None;
        }
        match head & 31 {
            1 | 5 => {
                if key && head & 31 != 5 {
                    return None;
                }
                slices = true;
            }
            // Some encoders repeat avcC parameter sets in every IDR.
            // A real configuration change still requires a fresh session.
            kind @ (7 | 8) => {
                let mut rest = config.get(6..)?;
                let len = u16::from_be_bytes(rest.get(..2)?.try_into().ok()?) as usize;
                if kind == 8 {
                    rest = rest.get(2 + len..)?.strip_prefix(&[1])?;
                }
                let len = u16::from_be_bytes(rest.get(..2)?.try_into().ok()?) as usize;
                if rest.get(2..2 + len)? != nal {
                    if kind != 7 || nal.len() > 65535 {
                        return None;
                    }
                    // Some remuxes change only VUI frame timing in avcC.
                    // The container PTS determines playback timing.
                    let old = parse_avcc(&rest[..len + 2], 2);
                    let new = parse_avcc(&p[..length + nal.len()], length);
                    let mut a = parse_sps(&old.first()?.rbsp).ok()?;
                    let b = parse_sps(&new.first()?.rbsp).ok()?;
                    a.num_units_in_tick = b.num_units_in_tick;
                    a.time_scale = b.time_scale;
                    a.fixed_frame_rate_flag = b.fixed_frame_rate_flag;
                    if a != b {
                        return None;
                    }
                }
            }
            6 | 9 | 12 => {}
            _ => return None,
        }
        visit(nal);
        p = &p[length + len..];
    }
    if !slices {
        return None;
    }
    Some(())
}
