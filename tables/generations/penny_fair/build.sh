#!/bin/sh
set -eu
src=$(cd "$(dirname "$0")" && pwd)
exec "$src/../build-table.sh" "$src" "${1:?usage: build.sh OUT}" "Penny Fair" "#532519,#f8da94,#af3629"
