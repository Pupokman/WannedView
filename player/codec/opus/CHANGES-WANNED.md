# Wanned View
Modified opus-decoder 0.1.1, December 2026. Replaced the direct CELT forward transform with RustFFT plans and reusable thread-local workspaces. Removed diagnostic file writes and logging blocks. The original package is included under third-party. Apache-2.0 option.

The transform uses the safe RustFFT API. SIMD dispatch in RustFFT is automatic.

Version 8 precomputes a compact symmetric CWRS table, uses local pulse buffers and cached energy, fuses rotation with the RustFFT workspace, and interleaves the two output channels during deemphasis. The original recurrence remains available for comparison.

The CELT decoder now precomputes the inverse pulse budget table for the 23 distinct cost rows. Allocation scratch space uses fixed arrays sized for the 21 bands. Direct CWRS row access and an exact two-coordinate tail reduce pulse search work. PCM conversion rounds using a signed bias and a saturating cast. Tests compare both neighbors of every rounding boundary and all final-pair codewords against the reference behavior.

The packet parser now enforces the 1275-byte limit per frame from RFC 6716 §3.2.1. It accepts large multi-frame and padded packets and retains the 120 ms duration limit.
