// Demux and presentation are independent of the Vulkan codec. A driver
// advertising a profile is insufficient without a matching packet feeder.
use super::{at, avc, File, Index};
use gpu_video::{
    parameters::{AvccPrefixLength, DecoderParameters, InputBytestreamFormatH264},
    profiles::{self, Profile},
    BytesDecoderH264, DecoderEvent, EncodedInputChunk, OutputFrame, RawFrameData, VideoDevice,
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::{sync_channel, Receiver},
    Arc,
};

trait Feeder {
    fn advance_output(&mut self, pts: u64) -> bool;
    fn start(&mut self, device: &VideoDevice, output: Output, output_from: u64) -> Option<()>;
    fn submit(&mut self, packet: &[u8], is_sync: bool, pts: u64, preroll: bool) -> Option<()>;
    fn finish(&mut self) -> Option<()>;
}
type Output = Box<dyn FnMut(OutputFrame<RawFrameData>) + Send>;
struct Avc {
    decoder: Option<BytesDecoderH264>,
    prefix: AvccPrefixLength,
    headers: Vec<u8>,
    config: Vec<u8>,
    depth: u32,
}
impl Feeder for Avc {
    fn advance_output(&mut self, pts: u64) -> bool {
        self.decoder.as_mut().is_some_and(|d| d.advance_output(pts))
    }
    fn start(&mut self, device: &VideoDevice, output: Output, output_from: u64) -> Option<()> {
        self.decoder = None;
        let params = DecoderParameters {
            max_in_flight_submissions: self.depth,
            indexed_output: true,
            output_from,
            bytestream_format: InputBytestreamFormatH264::Avcc {
                prefix_length: self.prefix,
            },
            ..Default::default()
        };
        self.decoder = Some(device.create_bytes_decoder_h264(params, output).ok()?);
        Some(())
    }
    fn submit(&mut self, packet: &[u8], is_sync: bool, pts: u64, preroll: bool) -> Option<()> {
        // Discard only non-reference VCL slices before the output cutoff.
        // Keep SEI and all IDR/reference access units in the decoder.
        let mut disposable = preroll && !is_sync;
        avc::visit_nals(
            packet,
            self.prefix.prefix_byte_length(),
            is_sync,
            &self.config,
            |nal| {
                disposable &= matches!(nal[0], 1 | 9 | 12);
            },
        )?;
        if disposable {
            return Some(());
        }
        let decoder = self.decoder.as_mut()?;
        if is_sync {
            decoder
                .decode(EncodedInputChunk {
                    data: &self.headers,
                    pts: Some(pts),
                })
                .ok()?;
        }
        decoder
            .decode(EncodedInputChunk {
                data: packet,
                pts: Some(pts),
            })
            .ok()?;
        decoder.process_event(DecoderEvent::SignalFrameEnd).ok()
    }
    fn finish(&mut self) -> Option<()> {
        self.decoder.as_mut()?.flush().ok()
    }
}
struct Delivery {
    frames: Receiver<OutputFrame<RawFrameData>>,
    overflow: Arc<AtomicBool>,
}
impl Delivery {
    fn new() -> (Self, Output) {
        let (tx, frames) = sync_channel(18);
        let overflow = Arc::new(AtomicBool::new(false));
        let failed = overflow.clone();
        (
            Self { frames, overflow },
            Box::new(move |f| {
                if tx.try_send(f).is_err() {
                    failed.store(true, Ordering::Release);
                }
            }),
        )
    }
}
pub(crate) struct Stream {
    feeder: Box<dyn Feeder>,
    delivery: Delivery,
    device: VideoDevice,
    input: usize,
    drained: bool,
    pub(super) output_from: u64,
    // All submissions, completed or not, count towards the same memory cap.
    depth: usize,
    limit: usize,
    // The cutoff may advance while callbacks for the old cutoff are
    // in flight. Remember which submissions actually return an image.
    pending: Vec<(u64, bool)>,
    ready: Vec<OutputFrame<RawFrameData>>,
    pub(crate) current: Option<RawFrameData>,
    dimensions: (u32, u32),
}
impl Stream {
    pub(super) fn avc(config: &[u8], w: u32, h: u32) -> Option<Self> {
        let cfg = rust_h264::nal::parse_avcc_config(config).ok()?;
        let sps = rust_h264::sps::parse_sps(&cfg.sps_nals.first()?.rbsp).ok()?;
        if sps.frame_crop_top_offset != 0 || sps.frame_crop_left_offset != 0 {
            return None;
        }
        let profile = match sps.profile_idc {
            66 => Profile::AvcBaseline,
            77 => Profile::AvcMain,
            100 => Profile::AvcHigh,
            _ => return None,
        };
        if cfg.sps_nals.len() != 1 || cfg.pps_nals.len() != 1 || !super::cinema_size(w, h) {
            return None;
        }
        let prefix = match cfg.length_size {
            1 => AvccPrefixLength::Bytes1,
            2 => AvccPrefixLength::Bytes2,
            4 => AvccPrefixLength::Bytes4,
            _ => return None,
        };
        // Preserve emulation-prevention bytes. Avc::new has already validated
        // exactly one SPS and PPS, each stored with a 16-bit length in avcC.
        let mut headers = Vec::new();
        let mut rest = config.get(6..)?;
        for kind in [7, 8] {
            if kind == 8 {
                rest = rest.strip_prefix(&[1])?;
            }
            let len = u16::from_be_bytes(rest.get(..2)?.try_into().ok()?);
            let nal = rest.get(2..2 + len as usize)?;
            if nal.first()? & 31 != kind || (cfg.length_size == 1 && len > 255) {
                return None;
            }
            headers.extend_from_slice(&(len as u32).to_be_bytes()[4 - cfg.length_size..]);
            headers.extend_from_slice(nal);
            rest = &rest[2 + len as usize..];
        }
        let depth = if w * h > 16_777_216 {
            3
        } else if w * h >= 4_000_000 {
            5
        } else {
            6
        };
        let feeder = Box::new(Avc {
            decoder: None,
            prefix,
            headers,
            config: config.to_vec(),
            depth,
        });
        let coded = (
            (sps.pic_width_in_mbs_minus1 + 1) * 16,
            (sps.pic_height_in_map_units_minus1 + 1) * 16,
        );
        Self::open(
            profile,
            coded,
            (w, h),
            sps.max_num_ref_frames,
            feeder,
            depth as usize,
        )
    }
    fn open(
        profile: Profile,
        coded: (u32, u32),
        dimensions: (u32, u32),
        refs: u32,
        mut feeder: Box<dyn Feeder>,
        depth: usize,
    ) -> Option<Self> {
        let device = profiles::open(profile, coded.0, coded.1, refs)?;
        let (delivery, out) = Delivery::new();
        feeder.start(&device, out, 0)?;
        Some(Self {
            feeder,
            delivery,
            device,
            input: 0,
            drained: false,
            output_from: 0,
            depth,
            limit: (64 * 1024 * 1024 / (dimensions.0 as usize * dimensions.1 as usize * 3 / 2))
                .clamp(depth, 18),
            pending: Vec::with_capacity(18),
            ready: Vec::with_capacity(18),
            current: None,
            dimensions,
        })
    }
    pub(super) fn advance_output(&mut self, pts: u64) -> bool {
        if !self.feeder.advance_output(pts) {
            return false;
        }
        self.output_from = pts;
        self.current = None;
        true
    }
    fn queued(&self, pts: u64) -> bool {
        self.pending.iter().any(|&(t, _)| t == pts)
    }
    pub(super) fn seek(&mut self, n: usize, output_from: u64) -> Option<()> {
        self.current = None;
        self.ready.clear();
        self.pending.clear();
        let (delivery, out) = Delivery::new();
        self.delivery = delivery;
        self.feeder.start(&self.device, out, output_from)?;
        self.output_from = output_from;
        self.input = n;
        self.drained = false;
        Some(())
    }
    pub(super) fn read(
        &mut self,
        f: &mut File,
        index: &Index,
        n: usize,
        buf: &mut Vec<u8>,
    ) -> Option<()> {
        self.current = None;
        let wanted = index.entries.get(n)?.tick;
        // Decode order can differ from presentation order. Use the verified
        // MP4/MKV timeline rather than the SPS worst-case reorder depth.
        while self.input < index.entries.len()
            && self.pending.len() < self.limit
            && (self.pending.len() < self.depth || !self.queued(wanted))
        {
            if self.output_from != 0
                && wanted <= self.output_from
                && self.queued(self.output_from)
                && self.queued(wanted)
            {
                break;
            }
            let e = index.entries.get(self.input)?;
            if e.size > 16 * 1024 * 1024 {
                return None;
            }
            let tick = index.composition.get(self.input).copied().unwrap_or(e.tick);
            if tick < wanted || self.queued(tick) {
                return None;
            }
            buf.resize(e.size as usize, 0);
            at(f, e.offset, buf)?;
            self.feeder
                .submit(buf, e.key, tick, tick < self.output_from)?;
            self.pending.push((tick, tick >= self.output_from));
            self.input += 1;
        }
        if !self.drained && self.input == index.entries.len() {
            self.feeder.finish()?;
            self.drained = true;
        }
        let slot = self.pending.iter().position(|&(ts, _)| ts == wanted)?;
        if !self.pending[slot].1 {
            self.pending.swap_remove(slot);
            return Some(());
        }
        loop {
            if self.delivery.overflow.load(Ordering::Acquire) {
                return None;
            }
            let output = if let Some(i) = self
                .ready
                .iter()
                .position(|f| f.metadata.pts == Some(wanted))
            {
                self.ready.swap_remove(i)
            } else {
                // SignalFrameEnd has submitted the wanted sample. A slow
                // transfer must not force extraneous reads or a CPU restart.
                self.delivery
                    .frames
                    .recv_timeout(std::time::Duration::from_millis(500))
                    .ok()?
            };
            let pts = output.metadata.pts?;
            if pts != wanted {
                if !self.queued(pts) || self.ready.iter().any(|f| f.metadata.pts == Some(pts)) {
                    return None;
                }
                self.ready.push(output);
                continue;
            }
            let frame = output.data;
            if (frame.width, frame.height) != self.dimensions
                || frame.frame.len()
                    != self.dimensions.0 as usize * self.dimensions.1 as usize * 3 / 2
            {
                return None;
            }
            self.pending.swap_remove(slot);
            self.current = (wanted >= self.output_from).then_some(frame);
            return Some(());
        }
    }
}
