#!/usr/bin/env bash
# H.264 and AV1 use independent branch profiles. Other crates,
# including build scripts and procedural macros, keep their normal flags.
set -eu
if [[ "${CARGO_CRATE_NAME:-}" == rav1d ]]; then
    exec bash "$(dirname "$0")/profile-av1.sh" "$@"
fi
if [[ "${CARGO_CRATE_NAME:-}" == rust_h264 ]]; then
    profile="${WV_AVC_PROFILE:-$(cd "$(dirname "$0")" && pwd)/avc.profdata}"
    exec "$@" "-Cprofile-use=$profile"
fi
exec "$@"
