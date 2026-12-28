//! Single-layer HEVC Main/Main10. Parse the parameter sets and reference
//! picture syntax on the CPU; leave CABAC and reconstruction to Vulkan.
use super::{super::hevc::Config, Gpu};
use ash::vk::{self, native::*};
use std::ptr;

struct Bits {
    buf: Vec<u8>,
    pos: usize,
}
impl Bits {
    fn new(nal: &[u8], limit: usize) -> Option<Self> {
        let mut buf = Vec::with_capacity(limit.min(nal.len()));
        let mut zeros = 0;
        for &b in nal.get(2..)?.iter().take(limit) {
            if zeros >= 2 && b == 3 {
                zeros = 0;
                continue;
            }
            zeros = if b == 0 { zeros + 1 } else { 0 };
            buf.push(b);
        }
        Some(Self { buf, pos: 0 })
    }
    fn u(&mut self, n: usize) -> Option<u32> {
        if n > 32 || self.pos + n > self.buf.len() * 8 {
            return None;
        }
        let mut out = 0;
        for _ in 0..n {
            out = out * 2 + ((self.buf[self.pos / 8] >> (7 - self.pos % 8)) & 1) as u32;
            self.pos += 1;
        }
        Some(out)
    }
    fn flag(&mut self) -> Option<u32> {
        self.u(1)
    }
    fn ue(&mut self) -> Option<u32> {
        let mut n = 0;
        while self.flag()? == 0 {
            n += 1;
            if n > 30 {
                return None;
            }
        }
        Some((1 << n) - 1 + self.u(n)?)
    }
    fn byte(&mut self, max: u8) -> Option<u8> {
        let v = self.ue()?;
        (v <= max as u32).then_some(v as u8)
    }
    fn signed(&mut self, lo: i8, hi: i8) -> Option<i8> {
        let v = self.ue()? as i32;
        let v = if v & 1 == 0 { -v / 2 } else { (v + 1) / 2 };
        (v >= lo as i32 && v <= hi as i32).then_some(v as i8)
    }
    fn ptl(&mut self, layers: u8) -> Option<StdVideoH265ProfileTierLevel> {
        if layers > 6 || self.u(2)? != 0 {
            return None;
        }
        let mut p: StdVideoH265ProfileTierLevel = unsafe { std::mem::zeroed() };
        p.flags.set_general_tier_flag(self.flag()?);
        p.general_profile_idc = self.u(5)?;
        if !matches!(p.general_profile_idc, 1 | 2) {
            return None;
        }
        self.u(32)?;
        p.flags.set_general_progressive_source_flag(self.flag()?);
        p.flags.set_general_interlaced_source_flag(self.flag()?);
        p.flags.set_general_non_packed_constraint_flag(self.flag()?);
        p.flags.set_general_frame_only_constraint_flag(self.flag()?);
        self.u(32)?;
        self.u(12)?;
        let id = self.u(8)?;
        p.general_level_idc = [30, 60, 63, 90, 93, 120, 123, 150, 153, 156, 180, 183, 186]
            .iter()
            .position(|&x| x == id)? as u32;
        if layers != 0 {
            let mut sub = [0; 8];
            for l in &mut sub[..layers as usize] {
                *l = self.u(2)?;
            }
            self.u((8 - layers as usize) * 2)?;
            for l in sub {
                if l & 2 != 0 {
                    self.u(32)?;
                    self.u(32)?;
                    self.u(24)?;
                }
                if l & 1 != 0 {
                    self.u(8)?;
                }
            }
        }
        Some(p)
    }
    fn dpb(&mut self, layers: u8, all: u32) -> Option<StdVideoH265DecPicBufMgr> {
        let mut dpb: StdVideoH265DecPicBufMgr = unsafe { std::mem::zeroed() };
        let n = layers as usize;
        for i in (if all != 0 { 0 } else { n })..=n {
            dpb.max_dec_pic_buffering_minus1[i] = self.byte(15)?;
            dpb.max_num_reorder_pics[i] = self.byte(dpb.max_dec_pic_buffering_minus1[i])?;
            dpb.max_latency_increase_plus1[i] = self.ue()?;
        }
        if all == 0 {
            for i in 0..n {
                dpb.max_dec_pic_buffering_minus1[i] = dpb.max_dec_pic_buffering_minus1[n];
                dpb.max_num_reorder_pics[i] = dpb.max_num_reorder_pics[n];
                dpb.max_latency_increase_plus1[i] = dpb.max_latency_increase_plus1[n];
            }
        }
        Some(dpb)
    }
    fn color(&mut self) -> Option<(bool, u32)> {
        if self.flag()? != 0 && self.u(8)? == 255 {
            self.u(32)?;
        }
        if self.flag()? != 0 {
            self.flag()?;
        }
        if self.flag()? == 0 {
            return Some((false, 2));
        }
        self.u(3)?;
        let full = self.flag()? != 0;
        let mat = if self.flag()? != 0 {
            self.u(16)?;
            self.u(8)?
        } else {
            2
        };
        Some((full, mat))
    }
}
#[derive(Clone, Default)]
struct Set {
    delta: Vec<(i32, bool)>,
}
impl Set {
    fn parse(
        b: &mut Bits,
        prev: &[Set],
        slice: bool,
    ) -> Option<(Self, StdVideoH265ShortTermRefPicSet, u8)> {
        let mut raw: StdVideoH265ShortTermRefPicSet = unsafe { std::mem::zeroed() };
        let mut delta = Vec::with_capacity(8);
        let mut predicted = 0;
        if !prev.is_empty() && b.flag()? != 0 {
            let idx = if slice { b.ue()? as usize } else { 0 };
            let base = &prev[prev.len().checked_sub(idx + 1)?];
            predicted = base.delta.len() as u8;
            raw.flags.set_inter_ref_pic_set_prediction_flag(1);
            raw.delta_idx_minus1 = idx as u32;
            let sign = b.flag()?;
            raw.flags.set_delta_rps_sign(sign);
            raw.abs_delta_rps_minus1 = b.ue()?.try_into().ok()?;
            let d = (raw.abs_delta_rps_minus1 as i32 + 1) * if sign != 0 { -1 } else { 1 };
            for i in 0..=base.delta.len() {
                let use_pic = b.flag()? != 0;
                if use_pic {
                    raw.used_by_curr_pic_flag |= 1 << i;
                }
                if use_pic || b.flag()? != 0 {
                    raw.use_delta_flag |= 1 << i;
                    let val = base.delta.get(i).map_or(0, |v| v.0).checked_add(d)?;
                    if val != 0 {
                        delta.push((val, use_pic));
                    }
                }
            }
            delta.sort_by_key(|v| (v.0 > 0, v.0.unsigned_abs()));
        } else {
            let neg = b.byte(8)?;
            let pos = b.byte(8 - neg)?;
            raw.num_negative_pics = neg;
            raw.num_positive_pics = pos;
            for positive in [false, true] {
                let mut poc = 0i32;
                for i in 0..if positive { pos } else { neg } {
                    let d: u16 = b.ue()?.try_into().ok()?;
                    let used = b.flag()? != 0;
                    if positive {
                        poc += d as i32 + 1;
                        raw.delta_poc_s1_minus1[i as usize] = d;
                        raw.used_by_curr_pic_s1_flag |= (used as u16) << i;
                    } else {
                        poc -= d as i32 + 1;
                        raw.delta_poc_s0_minus1[i as usize] = d;
                        raw.used_by_curr_pic_s0_flag |= (used as u16) << i;
                    }
                    delta.push((poc, used));
                }
            }
        }
        if delta.len() > 8 {
            return None;
        }
        Some((Self { delta }, raw, predicted))
    }
}
fn pps(
    b: &mut Bits,
    s: &StdVideoH265SequenceParameterSet,
) -> Option<StdVideoH265PictureParameterSet> {
    let mut p: StdVideoH265PictureParameterSet = unsafe { std::mem::zeroed() };
    p.pps_pic_parameter_set_id = b.byte(63)?;
    p.pps_seq_parameter_set_id = b.byte(15)?;
    if p.pps_seq_parameter_set_id != s.sps_seq_parameter_set_id {
        return None;
    }
    p.sps_video_parameter_set_id = s.sps_video_parameter_set_id;
    let f = &mut p.flags;
    f.set_dependent_slice_segments_enabled_flag(b.flag()?);
    f.set_output_flag_present_flag(b.flag()?);
    p.num_extra_slice_header_bits = b.u(3)? as u8;
    f.set_sign_data_hiding_enabled_flag(b.flag()?);
    f.set_cabac_init_present_flag(b.flag()?);
    p.num_ref_idx_l0_default_active_minus1 = b.byte(14)?;
    p.num_ref_idx_l1_default_active_minus1 = b.byte(14)?;
    p.init_qp_minus26 = b.signed(-38, 25)?;
    f.set_constrained_intra_pred_flag(b.flag()?);
    f.set_transform_skip_enabled_flag(b.flag()?);
    f.set_cu_qp_delta_enabled_flag(b.flag()?);
    if f.cu_qp_delta_enabled_flag() != 0 {
        p.diff_cu_qp_delta_depth = b.byte(s.log2_diff_max_min_luma_coding_block_size)?;
    }
    p.pps_cb_qp_offset = b.signed(-12, 12)?;
    p.pps_cr_qp_offset = b.signed(-12, 12)?;
    f.set_pps_slice_chroma_qp_offsets_present_flag(b.flag()?);
    f.set_weighted_pred_flag(b.flag()?);
    f.set_weighted_bipred_flag(b.flag()?);
    f.set_transquant_bypass_enabled_flag(b.flag()?);
    f.set_tiles_enabled_flag(b.flag()?);
    f.set_entropy_coding_sync_enabled_flag(b.flag()?);
    if f.tiles_enabled_flag() != 0 {
        p.num_tile_columns_minus1 = b.byte(19)?;
        p.num_tile_rows_minus1 = b.byte(21)?;
        f.set_uniform_spacing_flag(b.flag()?);
        if f.uniform_spacing_flag() == 0 {
            for v in &mut p.column_width_minus1[..p.num_tile_columns_minus1 as usize] {
                *v = b.ue()?.try_into().ok()?;
            }
            for v in &mut p.row_height_minus1[..p.num_tile_rows_minus1 as usize] {
                *v = b.ue()?.try_into().ok()?;
            }
        }
        f.set_loop_filter_across_tiles_enabled_flag(b.flag()?);
    }
    f.set_pps_loop_filter_across_slices_enabled_flag(b.flag()?);
    f.set_deblocking_filter_control_present_flag(b.flag()?);
    if f.deblocking_filter_control_present_flag() != 0 {
        f.set_deblocking_filter_override_enabled_flag(b.flag()?);
        f.set_pps_deblocking_filter_disabled_flag(b.flag()?);
        if f.pps_deblocking_filter_disabled_flag() == 0 {
            p.pps_beta_offset_div2 = b.signed(-6, 6)?;
            p.pps_tc_offset_div2 = b.signed(-6, 6)?;
        }
    }
    if b.flag()? != 0 {
        return None;
    }
    f.set_lists_modification_present_flag(b.flag()?);
    p.log2_parallel_merge_level_minus2 = b.byte(4)?;
    f.set_slice_segment_header_extension_present_flag(b.flag()?);
    if b.flag()? != 0 {
        return None;
    }
    Some(p)
}
pub(super) struct Parser {
    size: usize,
    vps: u8,
    sps: u8,
    pps: u8,
    extra: u8,
    output: bool,
    poc_bits: u8,
    has_long: bool,
    sets: Vec<Set>,
    last: i32,
    refs: Vec<(i32, i32)>,
    packet: Vec<u8>,
    offsets: Vec<u32>,
    pub(super) color: (bool, u32),
    headers: [Vec<u8>; 3],
}
impl Parser {
    pub(super) fn open(
        cfg: &Config,
        w: u32,
        h: u32,
        depth: usize,
        local: bool,
    ) -> Option<(Gpu, Box<Self>)> {
        let mut headers: [Vec<u8>; 3] = Default::default();
        let mut nals = cfg
            .prefix
            .windows(4)
            .enumerate()
            .filter(|(_, s)| *s == [0, 0, 0, 1])
            .map(|(i, _)| i)
            .peekable();
        while let Some(i) = nals.next() {
            let nal = cfg
                .prefix
                .get(i + 4..nals.peek().copied().unwrap_or(cfg.prefix.len()))?;
            let k = ((nal.first()? >> 1) & 63).checked_sub(32)?;
            let dst = headers.get_mut(k as usize)?;
            if !dst.is_empty() || nal.len() < 3 {
                return None;
            }
            *dst = nal.to_vec();
        }
        let mut b = Bits::new(&headers[0], 65535)?;
        let mut v: StdVideoH265VideoParameterSet = unsafe { std::mem::zeroed() };
        v.vps_video_parameter_set_id = b.u(4)? as u8;
        b.u(2)?;
        if b.u(6)? != 0 {
            return None;
        }
        v.vps_max_sub_layers_minus1 = b.u(3)? as u8;
        v.flags.set_vps_temporal_id_nesting_flag(b.flag()?);
        if b.u(16)? != 65535 {
            return None;
        }
        let vptl = b.ptl(v.vps_max_sub_layers_minus1)?;
        v.pProfileTierLevel = &vptl;
        let all = b.flag()?;
        v.flags.set_vps_sub_layer_ordering_info_present_flag(all);
        let vdpb = b.dpb(v.vps_max_sub_layers_minus1, all)?;
        v.pDecPicBufMgr = &vdpb;
        let mut b = Bits::new(&headers[1], 65535)?;
        let mut s: StdVideoH265SequenceParameterSet = unsafe { std::mem::zeroed() };
        s.sps_video_parameter_set_id = b.u(4)? as u8;
        if s.sps_video_parameter_set_id != v.vps_video_parameter_set_id {
            return None;
        }
        s.sps_max_sub_layers_minus1 = b.u(3)? as u8;
        s.flags.set_sps_temporal_id_nesting_flag(b.flag()?);
        let ptl = b.ptl(s.sps_max_sub_layers_minus1)?;
        s.pProfileTierLevel = &ptl;
        s.sps_seq_parameter_set_id = b.byte(15)?;
        s.chroma_format_idc = b.ue()?;
        if s.chroma_format_idc != 1 {
            return None;
        }
        s.pic_width_in_luma_samples = b.ue()?;
        s.pic_height_in_luma_samples = b.ue()?;
        s.flags.set_conformance_window_flag(b.flag()?);
        if s.flags.conformance_window_flag() != 0 {
            s.conf_win_left_offset = b.ue()?;
            s.conf_win_right_offset = b.ue()?;
            s.conf_win_top_offset = b.ue()?;
            s.conf_win_bottom_offset = b.ue()?;
        }
        if s.conf_win_left_offset != 0
            || s.conf_win_top_offset != 0
            || s.conf_win_right_offset > 32
            || s.conf_win_bottom_offset > 32
            || w + s.conf_win_right_offset * 2 != s.pic_width_in_luma_samples
            || h + s.conf_win_bottom_offset * 2 != s.pic_height_in_luma_samples
        {
            return None;
        }
        s.bit_depth_luma_minus8 = b.byte(2)?;
        s.bit_depth_chroma_minus8 = b.byte(2)?;
        if s.bit_depth_chroma_minus8 != s.bit_depth_luma_minus8 || s.bit_depth_luma_minus8 == 1 {
            return None;
        }
        let ten = s.bit_depth_luma_minus8 == 2;
        s.log2_max_pic_order_cnt_lsb_minus4 = b.byte(12)?;
        let all = b.flag()?;
        s.flags.set_sps_sub_layer_ordering_info_present_flag(all);
        let dpb = b.dpb(s.sps_max_sub_layers_minus1, all)?;
        s.pDecPicBufMgr = &dpb;
        s.log2_min_luma_coding_block_size_minus3 = b.byte(3)?;
        s.log2_diff_max_min_luma_coding_block_size =
            b.byte(3 - s.log2_min_luma_coding_block_size_minus3)?;
        s.log2_min_luma_transform_block_size_minus2 = b.byte(3)?;
        s.log2_diff_max_min_luma_transform_block_size =
            b.byte(3 - s.log2_min_luma_transform_block_size_minus2)?;
        s.max_transform_hierarchy_depth_inter = b.byte(5)?;
        s.max_transform_hierarchy_depth_intra = b.byte(5)?;
        s.flags.set_scaling_list_enabled_flag(b.flag()?);
        if s.flags.scaling_list_enabled_flag() != 0 && b.flag()? != 0 {
            return None;
        }
        s.flags.set_amp_enabled_flag(b.flag()?);
        s.flags.set_sample_adaptive_offset_enabled_flag(b.flag()?);
        if b.flag()? != 0 {
            return None;
        }
        s.num_short_term_ref_pic_sets = b.byte(64)?;
        let mut sets = vec![];
        let mut raw = vec![];
        for _ in 0..s.num_short_term_ref_pic_sets {
            let (set, r, _) = Set::parse(&mut b, &sets, false)?;
            sets.push(set);
            raw.push(r);
        }
        if !raw.is_empty() {
            s.pShortTermRefPicSet = raw.as_ptr();
        }
        let has_long = b.flag()? != 0;
        s.flags.set_long_term_ref_pics_present_flag(has_long as u32);
        if has_long && b.ue()? != 0 {
            return None;
        }
        s.flags.set_sps_temporal_mvp_enabled_flag(b.flag()?);
        s.flags.set_strong_intra_smoothing_enabled_flag(b.flag()?);
        let color = if b.flag()? != 0 {
            b.color()?
        } else {
            (false, 2)
        };
        let p = pps(&mut Bits::new(&headers[2], 65535)?, &s)?;
        let add = vk::VideoDecodeH265SessionParametersAddInfoKHR::default()
            .std_vp_ss(std::slice::from_ref(&v))
            .std_sp_ss(std::slice::from_ref(&s))
            .std_pp_ss(std::slice::from_ref(&p));
        // All standard parameter pointers are live until session creation returns.
        let mut g = unsafe {
            Gpu::new(
                s.pic_width_in_luma_samples,
                s.pic_height_in_luma_samples,
                ten,
                super::gpu::Headers::Hevc(&add),
                depth,
                local,
            )
        }
        .map_err(|e| {
            #[cfg(test)]
            eprintln!("HEVC session {e:?}");
            let _ = e;
        })
        .ok()?;
        g.visible_size(w, h)?;
        Some((
            g,
            Box::new(Self {
                size: cfg.length,
                vps: v.vps_video_parameter_set_id,
                sps: s.sps_seq_parameter_set_id,
                pps: p.pps_pic_parameter_set_id,
                extra: p.num_extra_slice_header_bits,
                output: p.flags.output_flag_present_flag() != 0,
                poc_bits: s.log2_max_pic_order_cnt_lsb_minus4 + 4,
                has_long,
                sets,
                last: 0,
                refs: Vec::with_capacity(8),
                packet: Vec::new(),
                offsets: Vec::new(),
                color,
                headers,
            }),
        ))
    }
    pub(super) fn reset(&mut self) {
        self.last = 0;
        self.refs.clear();
    }

    pub(super) fn packet(&mut self, g: &mut Gpu, mut data: &[u8]) -> Option<()> {
        self.packet.clear();
        self.offsets.clear();
        let mut first = None;
        while !data.is_empty() {
            let len = data
                .get(..self.size)?
                .iter()
                .fold(0usize, |a, &b| (a << 8) | b as usize);
            let nal = data.get(self.size..self.size + len)?;
            if len < 3 || nal[0] & 0x81 != 0 || nal[1] & 0xf8 != 0 || nal[1] & 7 == 0 {
                return None;
            }
            data = &data[self.size + len..];
            let kind = nal[0] >> 1;
            if kind >= 32 {
                if kind <= 34 && self.headers[(kind - 32) as usize] != nal {
                    return None;
                }
                continue;
            }
            if !matches!(kind,0..=9|16..=21) || self.offsets.len() >= 600 {
                return None;
            }
            if self.offsets.is_empty() {
                first = Some(nal);
            }
            if (nal[2] & 128 != 0) != self.offsets.is_empty() || first?[0] != nal[0] {
                return None;
            }
            self.offsets.push(self.packet.len() as u32);
            // Still parse the slice and update the RPS, but skip Annex B
            // assembly for disposable pictures preceding the seek target.
            if !g.preroll || kind >= 16 || kind & 1 != 0 {
                self.packet.extend_from_slice(&[0, 0, 1]);
                self.packet.extend_from_slice(nal);
            }
        }
        let nal = first?;
        let kind = nal[0] >> 1;
        let mut b = Bits::new(nal, 256)?;
        let irap = kind >= 16;
        let idr = matches!(kind, 19 | 20);
        let reference = irap || kind & 1 != 0;
        b.flag()?;
        if irap {
            b.flag()?;
        }
        if b.ue()? != self.pps as u32 {
            return None;
        }
        b.u(self.extra as usize)?;
        let slice = b.byte(2)?;
        if irap && slice != 2 || self.output && b.flag()? == 0 {
            return None;
        }
        let mut p: StdVideoDecodeH265PictureInfo = unsafe { std::mem::zeroed() };
        p.flags.set_IrapPicFlag(irap as u32);
        p.flags.set_IdrPicFlag(idr as u32);
        p.flags.set_IsReference(reference as u32);
        p.sps_video_parameter_set_id = self.vps;
        p.pps_seq_parameter_set_id = self.sps;
        p.pps_pic_parameter_set_id = self.pps;
        p.RefPicSetStCurrBefore.fill(255);
        p.RefPicSetStCurrAfter.fill(255);
        p.RefPicSetLtCurr.fill(255);
        let mut poc = 0;
        let mut retained = [-1; 8];
        let mut keep = 0;
        let mut names = [-1; 8];
        let mut before = 0;
        let mut after = 0;
        if !idr {
            let mask = (1i32 << self.poc_bits) - 1;
            let lsb = b.u(self.poc_bits as usize)? as i32;
            let prev = self.last & mask;
            let mut msb = self.last - prev;
            if irap && kind <= 18 {
                msb = 0;
            } else if prev - lsb > mask / 2 {
                msb = msb.checked_add(mask + 1)?;
            } else if lsb - prev > (mask + 1) / 2 {
                msb = msb.checked_sub(mask + 1)?;
            }
            poc = msb.checked_add(lsb)?;
            let use_sps = b.flag()?;
            p.flags.set_short_term_ref_pic_set_sps_flag(use_sps);
            let inline;
            let set = if use_sps != 0 {
                let n = self.sets.len().checked_sub(1)?;
                let idx = b.u((usize::BITS - n.leading_zeros()) as usize)? as usize;
                self.sets.get(idx)?
            } else {
                let start = b.pos;
                let (set, _, pred) = Set::parse(&mut b, &self.sets, true)?;
                p.NumBitsForSTRefPicSetInSlice = (b.pos - start).try_into().ok()?;
                p.NumDeltaPocsOfRefRpsIdx = pred;
                inline = set;
                &inline
            };
            if self.has_long && b.ue()? != 0 {
                return None;
            }
            for &(delta, used) in &set.delta {
                let target = poc.checked_add(delta)?;
                let Some(&(_, slot)) = self.refs.iter().find(|&&(num, _)| num == target) else {
                    if used {
                        return None;
                    } else {
                        continue;
                    }
                };
                retained[keep] = slot;
                keep += 1;
                if used {
                    names[before + after] = slot;
                    if delta < 0 {
                        p.RefPicSetStCurrBefore[before] = slot as u8;
                        before += 1;
                    } else {
                        p.RefPicSetStCurrAfter[after] = slot as u8;
                        after += 1;
                    }
                }
            }
        }
        if slice != 2 && before + after == 0 {
            return None;
        }
        if nal[1] & 7 == 1 && reference && !matches!(kind, 6..=9) {
            self.last = poc;
        }
        p.PicOrderCntVal = poc;
        self.refs
            .retain(|(_, slot)| retained[..keep].contains(slot));
        g.hevc_references(poc, &retained[..keep])?;
        // The slice headers and reference set have already been processed.
        // An earlier *_N picture cannot be used as a future reference.
        if g.preroll && !reference {
            return Some(());
        }
        let info = vk::VideoDecodeH265PictureInfoKHR::default()
            .std_picture_info(&p)
            .slice_segment_offsets(&self.offsets);
        // The slice offsets point into the validated Annex B block. vkCmdDecodeVideo
        // consumes the header and offset array before the next packet can mutate them.
        let id = unsafe {
            g.decode(
                &self.packet,
                ptr::from_ref(&info).cast(),
                &names[..before + after],
                0,
                None,
            )
        }
        .ok()?;
        if reference {
            self.refs.push((poc, id as i32));
        }
        g.show(id);
        Some(())
    }
}
#[test]
fn header_bounds() {
    assert!(Bits::new(&[], 8).is_none());
    let mut b = Bits::new(&[0, 1, 0, 0, 3, 1], 12).unwrap();
    assert_eq!(b.u(24), Some(1));
    assert_eq!(b.flag(), None);
    let mut b = Bits::new(&[0, 1, 0, 0, 0, 0, 0], 5).unwrap();
    assert!(b.ue().is_none());
}
