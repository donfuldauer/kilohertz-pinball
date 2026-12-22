#!/bin/sh
set -eu
src=$(cd "$(dirname "$0")" && pwd)
exec "$src/../build-table.sh" "$src" "${1:?usage: build.sh OUT}" "Night Post" "#131634,#ffc346,#31cde1"
