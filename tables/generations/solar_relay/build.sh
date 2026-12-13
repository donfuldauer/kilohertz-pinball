#!/bin/sh
set -eu
src=$(cd "$(dirname "$0")" && pwd)
exec "$src/../build-table.sh" "$src" "${1:?usage: build.sh OUT}" "Solar Relay" "#301540,#ffb418,#fe3425"
