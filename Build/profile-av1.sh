#!/usr/bin/env bash
set -eu
case "${CARGO_CRATE_NAME:-}" in
    rav1d|wannedmedia|wvmedia)
        if [[ -n "${WV_TRAIN_AV1:-}" ]]; then
            echo "Instrumenting $CARGO_CRATE_NAME" >&2
            exec "$@" "-Cprofile-generate=$WV_TRAIN_AV1"
        elif [[ "$CARGO_CRATE_NAME" == rav1d ]]; then
            exec "$@" "-Cprofile-use=$(cd "$(dirname "$0")" && pwd)/av1.profdata"
        fi
        ;;
esac
exec "$@"
