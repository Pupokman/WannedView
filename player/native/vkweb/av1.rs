//! Parse only AV1 syntax with the existing Rust decoder. Tile payloads
//! remain compressed until vkCmdDecodeVideoKHR consumes them.
use super::Gpu;
use ash::vk::{self, native::*};
use rav1d::{include::dav1d::headers::*, src::HardwareHeaders};
use std::ptr;
pub(super) struct Parser {
    headers: HardwareHeaders,
    seq: Vec<u8>,
    sb128: u8,
    order_bits: u8,
    pub(super) color: (bool, u32),
}
fn obu<'a>(rest: &mut &'a [u8]) -> Option<(u8, u8, &'a [u8])> {
    let (&head, mut bytes) = rest.split_first()?;
    if head & 0x81 != 0 {
        return None;
    }
    let temporal = if head & 4 != 0 {
        let (&ex, next) = bytes.split_first()?;
        if ex & 31 != 0 {
            return None;
        }
        bytes = next;
        ex >> 5
    } else {
        0
    };
    let mut len = bytes.len();
    if head & 2 != 0 {
        len = 0;
        for shift in (0..=28).step_by(7) {
            let (&b, next) = bytes.split_first()?;
            bytes = next;
            len |= ((b & 127) as usize) << shift;
            if b < 128 {
                break;
            }
            if shift == 28 {
                return None;
            }
        }
    }
    let payload = bytes.get(..len)?;
    *rest = &bytes[len..];
    Some(((head >> 3) & 15, temporal, payload))
}
impl Parser {
    pub(super) fn open(
        mut data: &[u8],
        w: u32,
        h: u32,
        depth: usize,
        local: bool,
    ) -> Option<(Gpu, Box<Self>)> {
        let seq = loop {
            let (kind, _, payload) = obu(&mut data)?;
            match kind {
                1 => break payload,
                2 | 5 | 15 => continue,
                _ => return None,
            }
        };
        if seq.len() > 4096 {
            return None;
        }
        let mut headers = HardwareHeaders::default();
        let s = headers.sequence(seq)?;
        if s.profile != 0
            || s.hbd > 1
            || s.layout != DAV1D_PIXEL_LAYOUT_I420
            || s.max_width != w as i32
            || s.max_height != h as i32
            || s.frame_id_numbers_present != 0
            || s.film_grain_present != 0
        {
            return None;
        }
        // All Vulkan StdVideo records contain only C integers and pointers.
        // Initialize unused and reserved fields to zero.
        let mut c: StdVideoAV1ColorConfig = unsafe { std::mem::zeroed() };
        c.flags.set_color_range(s.color_range.into());
        c.flags
            .set_separate_uv_delta_q(s.separate_uv_delta_q.into());
        c.flags
            .set_color_description_present_flag(s.color_description_present.into());
        c.BitDepth = 8 + s.hbd * 2;
        c.subsampling_x = 1;
        c.subsampling_y = 1;
        c.color_primaries = s.pri;
        c.transfer_characteristics = s.trc;
        c.matrix_coefficients = s.mtrx;
        c.chroma_sample_position = s.chr;
        let mut time: StdVideoAV1TimingInfo = unsafe { std::mem::zeroed() };
        time.flags
            .set_equal_picture_interval(s.equal_picture_interval.into());
        time.num_units_in_display_tick = s.num_units_in_tick;
        time.time_scale = s.time_scale;
        time.num_ticks_per_picture_minus_1 = s.num_ticks_per_picture.saturating_sub(1);
        let mut a: StdVideoAV1SequenceHeader = unsafe { std::mem::zeroed() };
        let f = &mut a.flags;
        f.set_still_picture(s.still_picture.into());
        f.set_reduced_still_picture_header(s.reduced_still_picture_header.into());
        f.set_use_128x128_superblock(s.sb128.into());
        f.set_enable_filter_intra(s.filter_intra.into());
        f.set_enable_intra_edge_filter(s.intra_edge_filter.into());
        f.set_enable_interintra_compound(s.inter_intra.into());
        f.set_enable_masked_compound(s.masked_compound.into());
        f.set_enable_warped_motion(s.warped_motion.into());
        f.set_enable_dual_filter(s.dual_filter.into());
        f.set_enable_order_hint(s.order_hint.into());
        f.set_enable_jnt_comp(s.jnt_comp.into());
        f.set_enable_ref_frame_mvs(s.ref_frame_mvs.into());
        f.set_enable_superres(s.super_res.into());
        f.set_enable_cdef(s.cdef.into());
        f.set_enable_restoration(s.restoration.into());
        f.set_timing_info_present_flag(s.timing_info_present.into());
        f.set_initial_display_delay_present_flag(s.display_model_info_present.into());
        a.frame_width_bits_minus_1 = s.width_n_bits.checked_sub(1)?;
        a.frame_height_bits_minus_1 = s.height_n_bits.checked_sub(1)?;
        a.max_frame_width_minus_1 = (w - 1) as u16;
        a.max_frame_height_minus_1 = (h - 1) as u16;
        a.order_hint_bits_minus_1 = s.order_hint_n_bits.saturating_sub(1);
        a.seq_force_integer_mv = s.force_integer_mv as u8;
        a.seq_force_screen_content_tools = s.screen_content_tools as u8;
        a.pColorConfig = &c;
        if s.timing_info_present != 0 {
            a.pTimingInfo = &time;
        }
        let g = unsafe { Gpu::new(w, h, s.hbd != 0, super::gpu::Headers::Av1(&a), depth, local) }
            .map_err(|e| {
                #[cfg(test)]
                eprintln!("AV1 session {e:?}");
                let _ = e;
            })
            .ok()?;
        Some((
            g,
            Box::new(Self {
                headers,
                seq: seq.to_vec(),
                sb128: s.sb128,
                order_bits: s.order_hint_n_bits,
                color: (s.color_range != 0, s.mtrx),
            }),
        ))
    }
    pub(super) fn reset(&mut self) {
        self.headers = HardwareHeaders::default();
        self.headers.sequence(&self.seq);
    }
    pub(super) fn packet(&mut self, g: &mut Gpu, mut data: &[u8], w: u32, h: u32) -> Option<()> {
        let mut shown = false;
        let mut pending = None;
        while !data.is_empty() {
            let unit = data;
            let (kind, temporal, payload) = obu(&mut data)?;
            let (frame, bytes, tile) = match kind {
                1 if self.seq == payload => continue,
                2 | 5 | 15 => continue,
                3 | 6 if !shown && pending.is_none() => {
                    let (a, pos) = self.headers.picture(payload, temporal)?;
                    if a.show_existing_frame != 0 {
                        if kind != 3 {
                            return None;
                        }
                        g.show_av1_reference(a.existing_frame_idx as usize)?;
                        shown = true;
                        continue;
                    }
                    if kind == 3 {
                        pending = Some((a, unit));
                        continue;
                    }
                    (a, &unit[..unit.len() - data.len()], payload.get(pos..)?)
                }
                4 if !shown => {
                    let (a, start) = pending.take()?;
                    (a, &start[..start.len() - data.len()], payload)
                }
                _ => return None,
            };
            if frame.width != [w as i32; 2]
                || frame.height != h as i32
                || frame.film_grain.present != 0
                || frame.super_res.enabled != 0
            {
                return None;
            }
            self.picture(g, &frame, bytes, tile)?;
            shown = frame.show_frame != 0;
        }
        (shown && pending.is_none()).then_some(())
    }
    fn picture(&self, g: &mut Gpu, a: &Dav1dFrameHeader, bytes: &[u8], tiles: &[u8]) -> Option<()> {
        let t = &a.tiling;
        let count = t.cols as usize * t.rows as usize;
        if count == 0
            || count > 512
            || t.update as usize >= count
            || t.cols > 64
            || t.rows > 64
            || t.n_bytes > 4
        {
            return None;
        }
        let mut offsets = [0u32; 512];
        let mut sizes = [0u32; 512];
        let mut pos = bytes.len().checked_sub(tiles.len())?;
        if count > 1 {
            // A single tile group covering the complete picture.
            if *tiles.first()? & 128 != 0 || t.n_bytes == 0 {
                return None;
            }
            pos += 1;
        }
        for i in 0..count {
            let size = if i + 1 == count {
                bytes.len().checked_sub(pos)?
            } else {
                let end = pos + t.n_bytes as usize;
                let len = bytes
                    .get(pos..end)?
                    .iter()
                    .rev()
                    .fold(0usize, |n, &v| (n << 8) | v as usize);
                pos = end;
                len + 1
            };
            if size == 0 || size > bytes.len().checked_sub(pos)? {
                return None;
            }
            offsets[i] = pos as u32;
            sizes[i] = size as u32;
            pos += size;
        }
        // Headers and tile bounds have been consumed. AV1 retains pixels
        // and entropy state only through refreshed reference slots. Hidden
        // pictures with refresh flags must still run, even in this packet.
        if g.preroll && a.refresh_frame_flags == 0 {
            return Some(());
        }
        let mut tile: StdVideoAV1TileInfo = unsafe { std::mem::zeroed() };
        tile.flags.set_uniform_tile_spacing_flag(t.uniform.into());
        tile.TileCols = t.cols;
        tile.TileRows = t.rows;
        tile.context_update_tile_id = t.update;
        tile.tile_size_bytes_minus_1 = t.n_bytes.saturating_sub(1);
        let mut widths = [0u16; 64];
        let mut heights = [0u16; 64];
        for i in 0..t.cols as usize {
            widths[i] = t.col_start_sb[i + 1].checked_sub(t.col_start_sb[i] + 1)?;
        }
        for i in 0..t.rows as usize {
            heights[i] = t.row_start_sb[i + 1].checked_sub(t.row_start_sb[i] + 1)?;
        }
        let cols = t.col_start_sb.map(|s| s << (4 + self.sb128));
        let rows = t.row_start_sb.map(|s| s << (4 + self.sb128));
        tile.pMiColStarts = cols.as_ptr();
        tile.pMiRowStarts = rows.as_ptr();
        tile.pWidthInSbsMinus1 = widths.as_ptr();
        tile.pHeightInSbsMinus1 = heights.as_ptr();
        let mut quant: StdVideoAV1Quantization = unsafe { std::mem::zeroed() };
        let q = &a.quant;
        quant.flags.set_using_qmatrix(q.qm.into());
        quant
            .flags
            .set_diff_uv_delta((q.udc_delta != q.vdc_delta || q.uac_delta != q.vac_delta) as u32);
        quant.base_q_idx = q.yac;
        quant.DeltaQYDc = q.ydc_delta;
        quant.DeltaQUDc = q.udc_delta;
        quant.DeltaQUAc = q.uac_delta;
        quant.DeltaQVDc = q.vdc_delta;
        quant.DeltaQVAc = q.vac_delta;
        quant.qm_y = q.qm_y;
        quant.qm_u = q.qm_u;
        quant.qm_v = q.qm_v;
        let mut seg: StdVideoAV1Segmentation = unsafe { std::mem::zeroed() };
        if a.segmentation.enabled != 0 {
            for (i, s) in a.segmentation.seg_data.d.iter().enumerate() {
                let values = [
                    s.delta_q,
                    s.delta_lf_y_v as i16,
                    s.delta_lf_y_h as i16,
                    s.delta_lf_u as i16,
                    s.delta_lf_v as i16,
                    s.r#ref.max(0) as i16,
                    s.skip as i16,
                    s.globalmv as i16,
                ];
                for (j, &v) in values.iter().enumerate() {
                    if v != 0 || j == 5 && s.r#ref >= 0 {
                        seg.FeatureEnabled[i] |= 1 << j;
                    }
                }
                seg.FeatureData[i] = values;
            }
        }
        let mut lf: StdVideoAV1LoopFilter = unsafe { std::mem::zeroed() };
        let l = &a.loopfilter;
        lf.flags
            .set_loop_filter_delta_enabled(l.mode_ref_delta_enabled.into());
        lf.flags
            .set_loop_filter_delta_update(l.mode_ref_delta_update.into());
        lf.loop_filter_level = [l.level_y[0], l.level_y[1], l.level_u, l.level_v];
        lf.loop_filter_sharpness = l.sharpness;
        lf.loop_filter_ref_deltas = l.mode_ref_deltas.ref_delta;
        lf.loop_filter_mode_deltas = l.mode_ref_deltas.mode_delta;
        if l.mode_ref_delta_update != 0 {
            lf.update_ref_delta = 255;
            lf.update_mode_delta = 3;
        }
        let c = &a.cdef;
        let cdef = StdVideoAV1CDEF {
            cdef_damping_minus_3: c.damping.saturating_sub(3),
            cdef_bits: c.n_bits,
            cdef_y_pri_strength: c.y_strength.map(|v| v >> 2),
            cdef_y_sec_strength: c.y_strength.map(|v| v & 3),
            cdef_uv_pri_strength: c.uv_strength.map(|v| v >> 2),
            cdef_uv_sec_strength: c.uv_strength.map(|v| v & 3),
        };
        let r = &a.restoration;
        // Vulkan requires log2(unit size) - 5. rav1d already stores the logarithm.
        let lr = StdVideoAV1LoopRestoration {
            FrameRestorationType: r.r#type.map(|v| match v {
                DAV1D_RESTORATION_WIENER => 1,
                DAV1D_RESTORATION_SGRPROJ => 2,
                DAV1D_RESTORATION_SWITCHABLE => 3,
                _ => 0,
            }),
            LoopRestorationSize: [
                r.unit_size[0].saturating_sub(5) as u16,
                r.unit_size[1].saturating_sub(5) as u16,
                r.unit_size[1].saturating_sub(5) as u16,
            ],
        };
        let mut gm: StdVideoAV1GlobalMotion = unsafe { std::mem::zeroed() };
        for (i, m) in a.gmv.iter().enumerate() {
            gm.GmType[i + 1] = m.r#type as u8;
            gm.gm_params[i + 1] = m.matrix;
        }
        let mut p: StdVideoDecodeAV1PictureInfo = unsafe { std::mem::zeroed() };
        let f = &mut p.flags;
        f.set_error_resilient_mode(a.error_resilient_mode.into());
        f.set_disable_cdf_update(a.disable_cdf_update.into());
        f.set_render_and_frame_size_different(a.have_render_size.into());
        f.set_allow_screen_content_tools(a.allow_screen_content_tools.into());
        f.set_is_filter_switchable((a.subpel_filter_mode == DAV1D_FILTER_SWITCHABLE) as u32);
        f.set_force_integer_mv(a.force_integer_mv.into());
        f.set_frame_size_override_flag(a.frame_size_override.into());
        f.set_buffer_removal_time_present_flag(a.buffer_removal_time_present.into());
        f.set_allow_intrabc(a.allow_intrabc.into());
        f.set_frame_refs_short_signaling(a.frame_ref_short_signaling.into());
        f.set_allow_high_precision_mv(a.hp.into());
        f.set_is_motion_mode_switchable(a.switchable_motion_mode.into());
        f.set_use_ref_frame_mvs(a.use_ref_frame_mvs.into());
        f.set_disable_frame_end_update_cdf((a.refresh_context == 0) as u32);
        f.set_allow_warped_motion(a.warp_motion.into());
        f.set_reduced_tx_set(a.reduced_txtp_set.into());
        f.set_reference_select(a.switchable_comp_refs.into());
        f.set_skip_mode_present(a.skip_mode_enabled.into());
        f.set_delta_q_present(a.delta.q.present.into());
        f.set_delta_lf_present(a.delta.lf.present.into());
        f.set_delta_lf_multi(a.delta.lf.multi.into());
        f.set_segmentation_enabled(a.segmentation.enabled.into());
        f.set_segmentation_update_map(a.segmentation.update_map.into());
        f.set_segmentation_temporal_update(a.segmentation.temporal.into());
        f.set_segmentation_update_data(a.segmentation.update_data.into());
        f.set_UsesLr((lr.FrameRestorationType != [0; 3]) as u32);
        f.set_usesChromaLr((lr.FrameRestorationType[1..] != [0; 2]) as u32);
        p.frame_type = a.frame_type;
        p.current_frame_id = a.frame_id;
        p.OrderHint = a.frame_offset;
        p.primary_ref_frame = a.primary_ref_frame;
        p.refresh_frame_flags = a.refresh_frame_flags;
        p.interpolation_filter = a.subpel_filter_mode.into();
        p.TxMode = a.txfm_mode;
        p.delta_q_res = a.delta.q.res_log2;
        p.delta_lf_res = a.delta.lf.res_log2;
        p.SkipModeFrame = a.skip_mode_refs.map(|r| (r + 1) as u8);
        p.coded_denom = a.super_res.width_scale_denominator.saturating_sub(9);
        p.pTileInfo = &tile;
        p.pQuantization = &quant;
        p.pSegmentation = &seg;
        p.pLoopFilter = &lf;
        p.pCDEF = &cdef;
        p.pLoopRestoration = &lr;
        p.pGlobalMotion = &gm;
        let mut names = [-1; 7];
        let mut reference: StdVideoDecodeAV1ReferenceInfo = unsafe { std::mem::zeroed() };
        reference.frame_type = a.frame_type as u8;
        reference.OrderHint = a.frame_offset;
        reference
            .flags
            .set_disable_frame_end_update_cdf((a.refresh_context == 0) as u32);
        reference
            .flags
            .set_segmentation_enabled(a.segmentation.enabled.into());
        if matches!(a.frame_type, 1 | 3) {
            for (i, &idx) in a.refidx.iter().enumerate() {
                let slot = g.slot(idx as usize)?;
                names[i] = slot;
                let hint = g.hint(slot);
                p.OrderHints[i + 1] = hint;
                reference.SavedOrderHints[i + 1] = hint;
                if self.order_bits != 0 {
                    let mask = 1u16 << self.order_bits;
                    let diff = (hint.wrapping_sub(a.frame_offset) as u16) & (mask - 1);
                    if diff != 0 && diff < mask / 2 {
                        reference.RefFrameSignBias |= 1 << (i + 1);
                    }
                }
            }
        }
        let info = vk::VideoDecodeAV1PictureInfoKHR::default()
            .std_picture_info(&p)
            .reference_name_slot_indices(names)
            .tile_offsets(&offsets[..count])
            .tile_sizes(&sizes[..count]);
        // Recording consumes the nested StdVideo pointers synchronously.
        let id = unsafe {
            g.decode(
                bytes,
                ptr::from_ref(&info).cast(),
                &names,
                a.refresh_frame_flags,
                Some(reference),
            )
        }
        .ok()?;
        if a.show_frame != 0 {
            g.show(id);
        }
        Some(())
    }
}
#[test]
fn obu_bounds() {
    for bytes in [&[0x0a, 0x80][..], &[0x0a, 2, 1], &[0x0e, 8, 0], &[0xff]] {
        assert!(obu(&mut &*bytes).is_none());
    }
}
