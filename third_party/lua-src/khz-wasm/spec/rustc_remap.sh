#!/bin/sh
# KP-072 (#166): RUSTC_WRAPPER used by build_module.sh when a remap root is
# given. It adds --remap-path-prefix=$KHZ_REMAP_ROOT=/khz to every rustc call.
# Passing the flag through RUSTFLAGS instead would change cargo's -C metadata
# hash (and so every symbol name and the code layout) whenever the root path
# differs, which is exactly what order_independence.sh must not depend on.
if [ -n "${KHZ_REMAP_ROOT:-}" ]; then
  exec "$@" "--remap-path-prefix=$KHZ_REMAP_ROOT=/khz"
fi
exec "$@"
