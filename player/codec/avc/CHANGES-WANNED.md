WannedView uses the MIT option of rust_h264 0.6.1 by roticv.
The matching original crate is in third-party/rust_h264-0.6.1.crate.

In src/decoder.rs, finalize_pending now skips construction of a decoded
picture buffer entry for a non-reference frame with no marking operations.
The original code copied the Y, U and V planes and immediately discarded
the unused entry. IDR, reference, field and marking cases use the original
logic. Deblocking and display cropping still apply to every picture.

In src/deblock.rs, an inter macroblock with uniform motion and no nonzero
coefficients has zero boundary strength on all internal edges. Only the
external edges are checked. If both adjacent blocks meet this condition,
the four external segments can use the same motion comparison.
In src/slice_context.rs, contiguous motion and index arrays use slice
copies. A uniform reference index uses a single lookup for each list.

Preview 10. In slice_context.rs, stationary P-skip and uniform B-skip
blocks for progressive 8-bit 4:2:0 use published reference rows directly.
For two references the kernel uses the same rounding and implicit weights
as the general path. Explicit weighting, negative weights, unsupported layouts
and nonzero movement still go through general prediction. Spatial direct
mode skips co-located refinements if neither candidate can change. P-skip
metadata is written with contiguous fills. Compare against Preview 9 with
audit/avc_profile.rs.

Preview 11. The x86-64 B-skip blend uses SSE2 for 8x8 chroma and
16x16 luma blocks. skip_blend.rs tests 65 weights on every pair of
8-bit inputs with padding and unaligned starts. The CABAC path and
reference picture handling in decode_cabac.rs, decoder.rs and
slice_context.rs avoid redundant motion and reference calculations.

## Preview 12

* simd/x86/edges.rs adds SSE2 vertical edge transposes and AVX2 normal luma and chroma filtering. Edges with strength 4 use the scalar reference. Inputs at other bit depths keep the original path.
* simd/x86.rs uses SSSE3 to blend 8-bit predictions when both weights are nonnegative and sum to 64. Equal weights use rounded byte averaging. Explicit identity prediction can bypass arithmetic. inter_pred.rs selects a fixed-size copy once per integer motion block and checks row bounds.
* dpb.rs checks already published reference pictures before computing wait positions. cabac.rs uses the normalization table, inlines context decisions and keeps refills out of the hot loop.
* decoder.rs reuses one macroblock metadata array for progressive 8-bit CABAC pictures with matching block count. decode_cabac.rs sets type and QP before the final pass writes motion metadata. Unused blocks after a partial first slice are reset. The row-parallel decoder stays on its original allocation path.
* The player supplies complete MP4 access units via decode_sample_nal. With one CABAC PPS a failed continuation aborts the sample, so the decoder no longer clones an entire partial picture for every additional slice. The original decode_nal recovery API and CAVLC backups remain available.

## Preview 13

* Decoder::flush_display moves complete progressive 8-bit YUV420 reference planes into the DPB. A read-only DisplayFrame holds an Arc while the player still uses the picture. Bottom padding is excluded from the visible slices. Other crops and field pictures retain the general output path.
* Decoder::plan_disposable resolves the header, reference lists, POC and frame number in decode order. DisposableWorker reconstructs a single non-reference picture and runs deblocking using its own scratch array. No reference picture is published early.
* The player only requests that worker at or above seven million pixels on systems with at least three logical CPUs. It keeps at most two outstanding replies, joins on reset and associates every reply with its MP4 composition time. Motion Photo stays synchronous.
* Build/avc-profile.sh applies an offline LLVM profile only to this crate. The four synthetic training clips are distinct from the five benchmark inputs. The original MIT license is unchanged.

## Preview 14

* decoder.rs and decode_cabac.rs keep one SliceContext across the first progressive 8-bit inter CABAC slice. The loop checks termination and skip bins once. It avoids redundant MVD clears only for a fresh grid. Other slices retain the general path.
* Stationary groups adjacent P-skip and spatial B-direct skip predictions only when the zero motion predictor is guaranteed. The worker verifies complete equal-stride 4:2:0 references. It flushes at row and slice boundaries and before any non-grouped prediction. Explicit weights and temporal B-direct stay on the general path.
* deblock.rs and slice_context.rs keep one pair of motion descriptors inline for uniform macroblocks. Split predictions allocate a reusable array on demand. Temporal POC tables are expanded for the DPB.
* cabac.rs combines range, normalization shift and state transitions into one lookup. The equivalence test exercises 255 normalized ranges, 128 states and four arithmetic offsets per pair.

## Preview 15

* cabac.rs reads each two-byte refill in one slice match. A short final word and overreads still receive zero padding. The refill tests compare both forms with byte arithmetic.
* chroma.rs reconstructs DC-only blocks from one rounded value. residual.rs uses the repeating two-row pattern for flat 4x4 lists at QP 24 and above. Right shifts and custom matrices use the general calculation.
* deblock.rs defers chroma parameters until an edge needs them. Zero thresholds skip plane loads. On x86-64, matching 8-bit Cb and Cr edges fill the two halves of one 16-lane filter. simd/x86/edges.rs transposes both 8-row vertical edges together using SSE2. Only p0 and q0 are written. Different thresholds, 10-bit samples and longer vertical edges use the independent filter.
* The paired-plane test compares the entire destination including padding, for horizontal and vertical edges, odd strides and mixed strengths. Decoder output is checked against FFmpeg before software scaling and conversion.

### 4K follow-up

* For complete progressive pictures of at least 27,000 macroblocks without row synchronization, keep only the predictor used by co-located direct mode. Spatial and temporal direct prediction both prefer L0 and take L1 only when L0 is absent. Construct this table from the completed block records after deblocking. Preserve both lists while reconstructing and filtering.
* One entry covers a uniform 16×16 macroblock. A split marker indexes a separate array of sixteen records. Only nonnegative reference indices are usable. Field pictures and row synchronization retain their original layout.
* The unit test checks 288 queries across uniform and split predictions, L1-only selection, absent references and an invalid offset. The additional 4K checks cover spatial prediction with four slices and temporal prediction with B-pyramid.

## Wanned View 8.0

Derive PartialEq for the parsed sequence parameter set. The player accepts repeated H.264 headers when only VUI clock fields differ and the container supplies the timeline.
