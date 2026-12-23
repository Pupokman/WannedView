// Demux and presentation are independent of the Vulkan codec. A driver
// advertising a profile is insufficient without a matching packet feeder.
use super::{access::Annex, at, File, Index};
use gpu_video::{
    parameters::DecoderParameters,
    profiles::{self, Profile},
    BytesDecoderH264, DecoderEvent, EncodedInputChunk, OutputFrame, RawFrameData, VideoDevice,
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::{sync_channel, Receiver},
    Arc,
};

trait Feeder {
    fn start(&mut self, device: &VideoDevice, output: Output) -> Option<()>;
    fn submit(&mut self, packet: &[u8], is_sync: bool, pts: u64) -> Option<()>;
    fn finish(&mut self) -> Option<()>;
}
type Output = Box<dyn FnMut(OutputFrame<RawFrameData>) + Send>;
struct Avc {
    decoder: Option<BytesDecoderH264>,
    annex: Annex,
    scratch: Vec<u8>,
}
impl Feeder for Avc {
    fn start(&mut self, device: &VideoDevice, output: Output) -> Option<()> {
        self.decoder = None;
        let params = DecoderParameters {
            max_in_flight_submissions: 1,
            ..Default::default()
        };
        self.decoder = Some(device.create_bytes_decoder_h264(params, output).ok()?);
        Some(())
    }
    fn submit(&mut self, packet: &[u8], is_sync: bool, pts: u64) -> Option<()> {
        self.annex.packet(packet, is_sync, &mut self.scratch)?;
        let decoder = self.decoder.as_mut()?;
        decoder
            .decode(EncodedInputChunk {
                data: &self.scratch,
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
        let feeder = Box::new(Avc {
            decoder: None,
            annex: Annex::new(config)?,
            scratch: Vec::new(),
        });
        let coded = (
            (sps.pic_width_in_mbs_minus1 + 1) * 16,
            (sps.pic_height_in_map_units_minus1 + 1) * 16,
        );
        Self::open(profile, coded, (w, h), sps.max_num_ref_frames, feeder)
    }
    fn open(
        profile: Profile,
        coded: (u32, u32),
        dimensions: (u32, u32),
        refs: u32,
        mut feeder: Box<dyn Feeder>,
    ) -> Option<Self> {
        let device = profiles::open(profile, coded.0, coded.1, refs)?;
        let (delivery, out) = Delivery::new();
        feeder.start(&device, out)?;
        Some(Self {
            feeder,
            delivery,
            device,
            input: 0,
            drained: false,
            current: None,
            dimensions,
        })
    }
    pub(super) fn seek(&mut self, n: usize) -> Option<()> {
        self.current = None;
        let (delivery, out) = Delivery::new();
        self.delivery = delivery;
        self.feeder.start(&self.device, out)?;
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
        for _ in 0..24 {
            if self.delivery.overflow.load(Ordering::Acquire) {
                return None;
            }
            if let Ok(output) = self.delivery.frames.try_recv() {
                let frame = output.data;
                if output.metadata.pts != Some(wanted)
                    || (frame.width, frame.height) != self.dimensions
                    || frame.frame.len()
                        != self.dimensions.0 as usize * self.dimensions.1 as usize * 3 / 2
                {
                    return None;
                }
                self.current = Some(frame);
                return Some(());
            }
            if self.drained {
                return None;
            }
            if let Some(e) = index.entries.get(self.input) {
                // At most 16 reordered pictures plus two submissions, bounded
                // further by a 48 MiB host-transfer window.
                let frame_bytes = self.dimensions.0 as usize * self.dimensions.1 as usize * 3 / 2;
                if self.input.saturating_sub(n) >= (48 * 1024 * 1024 / frame_bytes).min(18) {
                    return None;
                }
                if e.size > 16 * 1024 * 1024 {
                    return None;
                }
                let tick = index.composition.get(self.input).copied().unwrap_or(e.tick);
                buf.resize(e.size as usize, 0);
                at(f, e.offset, buf)?;
                self.feeder.submit(buf, e.key, tick)?;
                self.input += 1;
            } else {
                self.feeder.finish()?;
                self.drained = true;
            }
        }
        None
    }
}
