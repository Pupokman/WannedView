# Wanned View
Modified opus-decoder 0.1.1, December 2026. Replaced the direct CELT forward transform with RustFFT plans and reusable thread-local workspaces. Removed diagnostic file writes and logging blocks. The original package is included under third-party. Apache-2.0 option.

The transform uses the safe RustFFT API. SIMD dispatch in RustFFT is automatic.

Version 8 precomputes a compact symmetric CWRS table, uses local pulse buffers and cached energy, fuses rotation with the RustFFT workspace, and interleaves the two output channels during deemphasis. The original recurrence remains available for comparison.
