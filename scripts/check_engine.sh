#!/usr/bin/env bash
# Inspect production dependencies in isolation so workspace feature unification
# cannot hide a backend or a platform dependency in a custom host.
set -eu
cd "$(dirname "$0")/.."
check_tree() {
    local tree
    tree=$(cargo tree --locked -p pin_engine --prefix none --edges normal,build "$@")
    if grep -E '^(pin_app|pin_web|pin_web_audio|pin_audio|pin_render|sdl3(-sys)?|wgpu|egui|winit) ' <<<"$tree"; then
        echo "Platform dependency in pin_engine $*" >&2
        exit 1
    fi
    if [[ "$*" == "--no-default-features" ]] && grep -E '^(mlua|wasmtime|wasmi|notify) ' <<<"$tree"; then
        echo "Rules runtime in the backend-free build" >&2
        exit 1
    fi
}
check_tree --target all
check_tree --no-default-features
check_tree --target wasm32-unknown-unknown --no-default-features --features lua,wasmi
cargo test --locked -p pin_engine --no-default-features
cargo test --locked -p pin_engine --no-default-features --features lua,wasmi
