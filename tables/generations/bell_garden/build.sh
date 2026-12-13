#!/bin/sh
set -eu
src=$(cd "$(dirname "$0")" && pwd)
exec "$src/../build-table.sh" "$src" "${1:?usage: build.sh OUT}" "Bell Garden" "#164e44,#ffefbb,#d44772"
