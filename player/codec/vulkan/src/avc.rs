//! AVC access units for an external Vulkan video session. No device or
//! command buffer is owned here. One indexed sample must yield one picture.
use ash::vk::{self, native::*};
use h264_reader::nal::{
    Nal, RefNal,
    pps::PicParameterSet,
    slice::{DecRefPicMarking, MemoryManagementControlOperation as Mmco, SliceFamily, SliceHeader},
    sps::{ChromaFormat, FrameMbsFlags, PicOrderCntType, SeqParameterSet},
};

use crate::{
    backends::vulkan::codec::h264::parameters::{
        VkH264PictureParameterSet, VkH264SequenceParameterSet,
    },
    parser::{
        decoder_instructions::DecoderInstruction,
        h264::{
            AvccPrefixLength, InputBytestreamFormatH264, ParsedNalu, ParserH264, ParserOptionsH264,
            Slice,
        },
        reference_manager::{ReferenceContext, ReferenceId},
    },
};

pub struct Picture {
    pub data: Vec<u8>,
    pub offsets: Vec<u32>,
    pub info: StdVideoDecodeH264PictureInfo,
    pub setup: StdVideoDecodeH264ReferenceInfo,
    pub id: u64,
    /// Live DPB before this decode. Slice reference lists are built by the driver.
    pub refs: Vec<(u64, StdVideoDecodeH264ReferenceInfo)>,
}

pub struct Parser {
    prefix: AvccPrefixLength,
    headers: Vec<u8>,
    raw_pps: Box<[u8]>,
    sps: SeqParameterSet,
    sequence: VkH264SequenceParameterSet,
    picture: VkH264PictureParameterSet,
    context: h264_reader::Context,
    parser: ParserH264,
    references: ReferenceContext,
    // ReferenceContext may recycle internal IDs at every IDR.
    keys: Vec<(ReferenceId, u64)>,
    next: u64,
}

fn take_nal<'a>(bytes: &mut &'a [u8], prefix: usize) -> Option<&'a [u8]> {
    let len = bytes
        .get(..prefix)?
        .iter()
        .fold(0usize, |n, &b| (n << 8) | b as usize);
    let end = prefix.checked_add(len)?;
    let nal = bytes.get(prefix..end)?;
    if nal.len() < 2 || nal[0] & 0x80 != 0 {
        return None;
    }
    *bytes = &bytes[end..];
    Some(nal)
}

impl Parser {
    /// The player validates one progressive 8-bit 4:2:0 SPS/PPS pair per track.
    pub fn new(config: &[u8]) -> Option<Self> {
        if *config.first()? != 1 || config.get(5)? & 31 != 1 {
            return None;
        }
        let prefix = match config[4] & 3 {
            0 => AvccPrefixLength::Bytes1,
            1 => AvccPrefixLength::Bytes2,
            3 => AvccPrefixLength::Bytes4,
            _ => return None,
        };
        let mut rest = &config[6..];
        let seq = take_nal(&mut rest, 2)?;
        rest = rest.strip_prefix(&[1])?;
        let pic = take_nal(&mut rest, 2)?;
        if seq[0] & 31 != 7 || pic[0] & 31 != 8 {
            return None;
        }
        let sps = SeqParameterSet::from_bits(RefNal::new(seq, &[], true).rbsp_bits()).ok()?;
        let profile: u8 = sps.profile_idc.into();
        if !matches!(profile, 66 | 77 | 100)
            || sps.frame_mbs_flags != FrameMbsFlags::Frames
            || sps.chroma_info.chroma_format != ChromaFormat::YUV420
            || sps.chroma_info.bit_depth_luma_minus8 != 0
            || sps.chroma_info.bit_depth_chroma_minus8 != 0
            || matches!(sps.pic_order_cnt, PicOrderCntType::TypeOne { .. })
            || sps.max_num_ref_frames > 16
            || sps
                .frame_cropping
                .as_ref()
                .is_some_and(|c| c.left_offset != 0 || c.top_offset != 0)
        {
            return None;
        }
        sps.pixel_dimensions().ok()?;
        let mut context = h264_reader::Context::new();
        context.put_seq_param_set(sps.clone());
        let pps =
            PicParameterSet::from_bits(&context, RefNal::new(pic, &[], true).rbsp_bits()).ok()?;
        if pps.slice_groups.is_some() {
            return None;
        }
        context.put_pic_param_set(pps.clone());
        let mut headers = Vec::new();
        let width = prefix.prefix_byte_length();
        for nal in [seq, pic] {
            if width == 1 && nal.len() > 255 {
                return None;
            }
            headers.extend_from_slice(&(nal.len() as u32).to_be_bytes()[4 - width..]);
            headers.extend_from_slice(nal);
        }
        let sequence = VkH264SequenceParameterSet::from(&sps);
        if sequence.sps.level_idc == StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_INVALID {
            return None;
        }
        let mut result = Self {
            prefix,
            headers,
            raw_pps: pic.into(),
            sps,
            sequence,
            picture: VkH264PictureParameterSet::from(&pps),
            context,
            parser: ParserH264::default(),
            references: ReferenceContext::default(),
            keys: Vec::with_capacity(17),
            next: 1,
        };
        result.reset()?;
        Some(result)
    }

    pub fn reset(&mut self) -> Option<()> {
        self.parser = ParserH264::new(ParserOptionsH264 {
            input_format: InputBytestreamFormatH264::Avcc {
                prefix_length: self.prefix,
            },
            ..Default::default()
        });
        self.parser.parse(&self.headers, None).ok()?;
        self.references = ReferenceContext::default();
        self.keys.clear();
        Some(())
    }

    /// The owned wrappers keep any nested scaling-list pointers alive.
    pub fn parameters(&self) -> vk::VideoDecodeH264SessionParametersAddInfoKHR<'_> {
        vk::VideoDecodeH264SessionParametersAddInfoKHR::default()
            .std_sp_ss(std::slice::from_ref(&self.sequence.sps))
            .std_pp_ss(std::slice::from_ref(&self.picture.pps))
    }

    // One complete VCL unit is already delimited by its AVCC length.
    // Parse the header in place and copy the escaped payload only when
    // producing the Annex B packet, without scanning it as a byte stream.
    fn single(&mut self, nal: &[u8], pts: u64) -> Option<Picture> {
        let payload = &nal[..=nal.iter().rposition(|&b| b != 0)?];
        // Reject embedded Annex B boundaries in a length-prefixed NAL.
        if memchr::memmem::find(payload, &[0, 0, 1]).is_some()
            || memchr::memmem::find(payload, &[0, 0, 0]).is_some()
        {
            return None;
        }
        let nal = RefNal::new(payload, &[], true);
        let nal_header = nal.header().ok()?;
        let (header, sps, pps) =
            SliceHeader::from_bits(&self.context, &mut nal.rbsp_bits(), nal_header).ok()?;
        if header.first_mb_in_slice != 0 {
            return None;
        }
        let intra = header.slice_type.family == SliceFamily::I;
        let slice = Slice {
            nal_header,
            header: std::sync::Arc::new(header),
            pps_id: pps.pic_parameter_set_id,
            rbsp_bytes: Vec::new(),
            sps: sps.clone(),
            pps: pps.clone(),
        };
        self.picture(vec![(slice, Some(pts))], pts, intra, Some(payload))
    }

    /// On error the caller must discard this stream or reset at an IDR.
    pub fn packet(&mut self, mut packet: &[u8], pts: u64) -> Option<Picture> {
        let width = self.prefix.prefix_byte_length();
        let mut count = 0;
        let mut vcl = 0;
        while !packet.is_empty() {
            count += 1;
            if count > 1024 {
                return None;
            }
            let start = packet;
            let nal = take_nal(&mut packet, width)?;
            match nal[0] & 31 {
                1 | 5 => {
                    if vcl == 0 && packet.is_empty() {
                        return self.single(nal, pts);
                    }
                    // Reject a second AU. Keep emulation-prevention bytes intact.
                    if !self
                        .parser
                        .parse(&start[..width + nal.len()], Some(pts))
                        .ok()?
                        .is_empty()
                    {
                        return None;
                    }
                    vcl += 1;
                }
                7 => {
                    let mut seq =
                        SeqParameterSet::from_bits(RefNal::new(nal, &[], true).rbsp_bits()).ok()?;
                    // Some muxers override VUI timing. Presentation uses container PTS.
                    if let (Some(a), Some(b)) = (&mut seq.vui_parameters, &self.sps.vui_parameters)
                    {
                        a.timing_info = b.timing_info.clone();
                    }
                    if seq != self.sps {
                        return None;
                    }
                }
                8 if nal == self.raw_pps.as_ref() => {}
                6 | 9 | 12 => {}
                _ => return None,
            }
        }
        let mut units = self.parser.flush().ok()?;
        if units.len() != 1 || vcl == 0 {
            return None;
        }
        let mut slices = Vec::with_capacity(vcl);
        let mut intra = true;
        for nalu in units.pop()?.0 {
            if let ParsedNalu::Slice(slice) = nalu.parsed {
                if slices.is_empty() && slice.header.first_mb_in_slice != 0 {
                    return None;
                }
                intra &= slice.header.slice_type.family == SliceFamily::I;
                slices.push((slice, nalu.pts));
            }
        }
        if slices.len() != vcl {
            return None;
        }
        self.picture(slices, pts, intra, None)
    }

    fn picture(
        &mut self,
        slices: Vec<(Slice, Option<u64>)>,
        pts: u64,
        intra: bool,
        single: Option<&[u8]>,
    ) -> Option<Picture> {
        let mut result = None;
        for instruction in self.references.put_picture(slices).ok()? {
            let idr = matches!(instruction, DecoderInstruction::Idr { .. });
            let (frame, key) = match instruction {
                DecoderInstruction::Idr {
                    decode_info,
                    reference_id,
                }
                | DecoderInstruction::Decode {
                    decode_info,
                    reference_id,
                } => (decode_info, reference_id),
                DecoderInstruction::Drop { reference_ids } => {
                    self.keys.retain(|(id, _)| !reference_ids.contains(id));
                    continue;
                }
                _ => return None,
            };
            if idr {
                self.keys.clear();
            }
            if (!idr && self.keys.is_empty())
                || frame.pts != Some(pts)
                || frame.reference_pictures.len() > self.sps.max_num_ref_frames.max(1) as usize
            {
                return None;
            }
            let mut refs = Vec::with_capacity(frame.reference_pictures.len());
            for r in frame.reference_pictures {
                let &(_, id) = self.keys.iter().find(|(k, _)| *k == r.id)?;
                refs.push((id, r.into()));
            }
            let id = self.next;
            self.next = self.next.checked_add(1)?;
            self.keys.push((key, id));
            let header = &frame.header;
            let marking = header.dec_ref_pic_marking.as_ref();
            let mut setup: StdVideoDecodeH264ReferenceInfo = frame.picture_info.into();
            match marking {
                Some(DecRefPicMarking::Idr {
                    long_term_reference_flag: true,
                    ..
                }) => setup.flags.set_used_for_long_term_reference(1),
                Some(DecRefPicMarking::Adaptive(ops)) => {
                    for op in ops {
                        match op {
                            Mmco::AllRefPicturesUnused => setup.FrameNum = 0,
                            Mmco::CurrentUsedForLongTerm {
                                long_term_frame_idx,
                            } => {
                                setup.flags.set_used_for_long_term_reference(1);
                                setup.FrameNum = (*long_term_frame_idx).try_into().ok()?;
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
            let info = StdVideoDecodeH264PictureInfo {
                flags: StdVideoDecodeH264PictureInfoFlags {
                    _bitfield_align_1: [],
                    __bindgen_padding_0: [0; 3],
                    _bitfield_1: StdVideoDecodeH264PictureInfoFlags::new_bitfield_1(
                        0,
                        intra.into(),
                        idr.into(),
                        0,
                        marking.is_some().into(),
                        0,
                    ),
                },
                PicOrderCnt: frame.picture_info.PicOrderCnt_for_decoding,
                seq_parameter_set_id: frame.sps_id,
                pic_parameter_set_id: frame.pps_id,
                frame_num: header.frame_num,
                idr_pic_id: header.idr_pic_id.unwrap_or(0).try_into().ok()?,
                reserved1: 0,
                reserved2: 0,
            };
            let (data, offsets) = if let Some(payload) = single {
                let mut data = Vec::with_capacity(4 + payload.len());
                data.extend_from_slice(&[0, 0, 0, 1]);
                data.extend_from_slice(payload);
                (data, vec![0])
            } else {
                let offsets = frame
                    .slice_indices
                    .into_iter()
                    .map(u32::try_from)
                    .collect::<Result<_, _>>()
                    .ok()?;
                (frame.rbsp_bytes, offsets)
            };
            result = Some(Picture {
                data,
                offsets,
                info,
                setup,
                id,
                refs,
            });
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::Parser;

    // Synthetic 32x32 grey frames with two slices, in decode order.
    const SPS: &[u8] = &[
        0x67, 0x64, 0x00, 0x0a, 0xac, 0xd9, 0x49, 0x6c, 0x04, 0x40, 0, 0, 3, 0, 0x40, 0, 0, 0x0c,
        3, 0xc4, 0x89, 0x65, 0x80,
    ];
    const PPS: &[u8] = &[0x68, 0xeb, 0xe3, 0xcb, 0x22, 0xc0];
    const IDR: &[&[u8]] = &[
        &[
            0x65, 0x88, 0x84, 0, 0x37, 0xff, 0xfe, 0xf6, 0xf0, 0xfe, 3, 0x42, 0x50, 0x97, 0xc1,
        ],
        &[
            0x65, 0x62, 0x21, 0, 0x0d, 0xff, 0xfe, 0xf6, 0xf0, 0xfe, 3, 0x42, 0x50, 0x97, 0xc1,
        ],
    ];
    const P: &[&[u8]] = &[
        &[0x41, 0x9a, 0x23, 0x6c, 0x43, 0x3f, 0xfe, 0xb8],
        &[0x41, 0x66, 0x88, 0xdb, 0x10, 0xcf, 0xfe, 0xb8],
    ];
    const B: &[&[u8]] = &[
        &[0x01, 0x9e, 0x62, 0x6a, 0x42, 0xbf, 0x93, 0x80],
        &[0x01, 0x67, 0x98, 0x9a, 0x90, 0xaf, 0x93, 0x80],
    ];

    fn pack(width: usize, nals: &[&[u8]]) -> Vec<u8> {
        let mut result = Vec::new();
        for nal in nals {
            result.extend_from_slice(&(nal.len() as u32).to_be_bytes()[4 - width..]);
            result.extend_from_slice(nal);
        }
        result
    }

    fn config(width: usize) -> Vec<u8> {
        let mut cfg = vec![1, 100, 0, 10, 0xfc | (width as u8 - 1), 0xe1];
        cfg.extend(pack(2, &[SPS]));
        cfg.push(1);
        cfg.extend(pack(2, &[PPS]));
        cfg
    }

    #[test]
    fn avcc_widths_slices_and_dpb() {
        for width in [1, 2, 4] {
            let mut p = Parser::new(&config(width)).unwrap();
            let params = p.parameters();
            assert_eq!((params.std_sps_count, params.std_pps_count), (1, 1));
            let i = p.packet(&pack(width, IDR), 0).unwrap();
            assert_eq!(i.offsets, [0, 19]);
            assert_eq!(&i.data[..4], &[0, 0, 0, 1]);
            assert_eq!(&i.data[23..], IDR[1]);
            assert!(i.refs.is_empty());
            let f = p.packet(&pack(width, P), 3).unwrap();
            assert_eq!(f.refs.len(), 1);
            assert_eq!(f.refs[0].0, i.id);
            let b_ref = p
                .packet(
                    &pack(
                        width,
                        &[
                            &[0x41, 0x9e, 0x41, 0x78, 0x85, 0x7f, 0x93, 0x81],
                            &[0x41, 0x67, 0x90, 0x5e, 0x21, 0x5f, 0x93, 0x81],
                        ],
                    ),
                    2,
                )
                .unwrap();
            assert_eq!(b_ref.info.flags.is_reference(), 1);
            let b = p.packet(&pack(width, B), 1).unwrap();
            assert_eq!(b.info.flags.is_reference(), 0);
            assert!(b.refs.iter().any(|&(key, _)| key == b_ref.id));
            let next = p.packet(&pack(width, IDR), 4).unwrap();
            assert!(next.refs.is_empty() && next.id > b.id);
            p.reset().unwrap();
            assert!(p.packet(&pack(width, P), 5).is_none());
            p.reset().unwrap();
            assert!(p.packet(&pack(width, IDR), 0).unwrap().id > next.id);
        }
    }

    #[test]
    fn single_vcl_matches_streaming_parser() {
        for width in [1, 2, 4] {
            let mut direct = Parser::new(&config(width)).unwrap();
            let mut streaming = Parser::new(&config(width)).unwrap();
            let b_ref: &[&[u8]] = &[&[0x41, 0x9e, 0x41, 0x78, 0x85, 0x7f, 0x93, 0x81]];
            for (pts, nals) in [IDR, P, b_ref, B, IDR].into_iter().enumerate() {
                let mut nal = nals[0].to_vec();
                nal.extend_from_slice(&[0, 0, 3, 1, 7, 0, 0]);
                let mut packet = pack(width, &[&[6, 128], &nal]);
                let a = direct
                    .packet(&packet, pts as u64)
                    .unwrap_or_else(|| panic!("width={width}, sample={pts}"));
                // A trailing filler NAL keeps this sample on the general path.
                packet.extend(pack(width, &[&[12, 128]]));
                let b = streaming.packet(&packet, pts as u64).unwrap();
                assert_eq!(a.data, b.data);
                assert_eq!(a.offsets, b.offsets);
                assert_eq!(a.info.PicOrderCnt, b.info.PicOrderCnt);
                assert_eq!(a.id, b.id);
                assert_eq!(
                    a.refs.iter().map(|r| r.0).collect::<Vec<_>>(),
                    b.refs.iter().map(|r| r.0).collect::<Vec<_>>()
                );
            }
            direct.reset().unwrap();
            assert!(direct.packet(&pack(width, &[IDR[1]]), 0).is_none());
            for suffix in [[0, 0, 1, 9], [0, 0, 0, 9]] {
                let nal = [IDR[0], &suffix].concat();
                assert!(direct.packet(&pack(width, &[&nal]), 0).is_none());
            }
        }
    }

    #[test]
    fn reject_truncation_changed_parameters_and_second_picture() {
        let cfg = config(4);
        for len in 0..cfg.len() {
            assert!(Parser::new(&cfg[..len]).is_none());
        }
        assert!(Parser::new(&config(3)).is_none());
        let mut p = Parser::new(&cfg).unwrap();
        let mut packet = pack(4, &[SPS, PPS]);
        packet.extend(pack(4, IDR));
        assert!(p.packet(&packet, 0).is_some());
        for index in [5, 4 + SPS.len() + 5] {
            let mut changed = packet.clone();
            changed[index] ^= 1;
            assert!(p.packet(&changed, 1).is_none());
            p.reset().unwrap();
        }
        assert!(p.packet(&packet[..packet.len() - 1], 1).is_none());
        p.reset().unwrap();
        packet.extend(pack(4, P));
        assert!(p.packet(&packet, 1).is_none());
    }
}
