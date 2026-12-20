#!/bin/bash
set -e

cd "$(dirname "$0")"
export KINGY_ARCH=x86_64
if [ "$1" = "--arch" ]; then
    KINGY_ARCH="$2"
    shift 2
fi
./dev.sh artifacts --release --arch "$KINGY_ARCH"
exec python3 tools/remote_update.py serve "$@"
