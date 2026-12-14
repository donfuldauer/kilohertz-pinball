#!/usr/bin/env bash
# Usage: scripts/gate_a3.sh
# Linux with Xvfb, XTest and lavapipe. Evidence goes under target/gate_a3.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
if (( $# > 1 )) || [[ $# == 1 && $1 != --from-matrix ]]; then echo 'usage: scripts/gate_a3.sh [--from-matrix]' >&2; exit 2; fi
exec python3 -I scripts/gate_a3/run.py "$@"
