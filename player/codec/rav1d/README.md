# Rust AV1 decoder for Wanned View

Based on [rav1d 1.1.0](https://github.com/memorysafety/rav1d), distributed under the BSD 2-Clause license in COPYING. See THANKS.md for upstream contributors.

The local version uses Rust intrinsics on x86-64 for 8-bit subpixel prediction and constrained directional enhancement. The added routines are in src/wv_mc.rs and src/wv_cdef.rs. Entry points are in src/mc.rs and src/cdef.rs. Small inverse transforms use a reduced scratch buffer in src/itx.rs. The assembly files, build script and assembler dependencies are omitted. Build with the parent player manifest. Use the web_check test described in BUILD.txt to verify decoded pictures and seek positions.

Preview 18 adds SSE2 compound preparation and averaging, a four-symbol entropy fast path, early rejection of unfiltered edges and zero-row checks in the inverse transform. These changes affect src/mc.rs, src/wv_mc.rs, src/msac.rs, src/loopfilter.rs and src/itx.rs.

On AVX2-capable x86-64 processors, src/wv_dct.rs applies the same 1-D DCT operations to eight 8-bit video rows or columns at once. The shared arithmetic lives in src/itx_1d.rs. Small blocks, other transforms, higher bit depths and CPUs without AVX2 retain the scalar inverse transform.
