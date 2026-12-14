#!/bin/sh
set -eu
src=$(cd "$(dirname "$0")" && pwd)
exec sh "$src/../build-table.sh" "$src" "$1" 'Deep Current' '#040e2a,#39ead8,#ff613e'
