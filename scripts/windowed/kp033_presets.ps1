# The camera-preset captures on the Windows desktop (the Windows counterpart
# of scripts/windowed/kp033_presets.sh): builds the grey-box bundle and the
# release pin_app, then runs the windowed test
# `camera_presets_on_the_windows_desktop` (crates/pin_app/tests/windowed,
# desktop_captures.rs), which starts the app on the real GPU (Direct3D 12),
# presses the keys with SendInput and captures the app's client area from
# the desktop with GDI:
#
#   powershell -ExecutionPolicy Bypass -File scripts/windowed/kp033_presets.ps1 -OutDir <dir> [-SettleS 4]
#
# Captures (PNG), as kp033_presets.sh: preset_<NN>_<name>.png (NN 01..12:
# F1..F12, 13 custom and 14 cabinet from the configuration, one app start
# each), held_none.png, held_left_flipper.png, launch_idle.png,
# held_launch.png, and each run's app_<run>.log. The run fails when the app
# does not present a frame within 120 s, a capture is blank (grey spread
# under 10 %), or no launch capture differs from launch_idle.png.
# The run needs an unlocked interactive desktop; it takes the foreground for
# the app's window, so leave the machine alone while it runs.
# Environment: CARGO_TARGET_DIR, KP_GREYBOX_BUNDLE.
param(
    [Parameter(Mandatory = $true)][string]$OutDir,
    [int]$SettleS = 4
)
$ErrorActionPreference = "Stop"
. (Join-Path $PSScriptRoot "common.ps1")
Set-Location $KpRoot
$paths = Get-KpPaths $OutDir "kp033-windows"
Clear-KpMinGw "kp033_presets.ps1"
$env:CARGO_TARGET_DIR = $paths.target
New-Item -ItemType Directory -Force -Path $paths.out | Out-Null
$summary = Join-Path $paths.out "summary.txt"
Remove-Item -Force -ErrorAction SilentlyContinue $summary

Build-KpGreybox $summary $paths.bundle
Invoke-KpStep $summary "cargo build --release -p pin_app failed" {
    cargo build --release -p pin_app
}

$env:KP_GREYBOX_BUNDLE = $paths.bundle
$env:KP_PIN_APP = $paths.app
$env:KP_WINDOWED_OUT = $paths.out
$env:KP_CAPTURE_SETTLE_S = "$SettleS"
Remove-Item Env:PIN_FORCE_FALLBACK_ADAPTER -ErrorAction SilentlyContinue
cargo test --release -p pin_app --test windowed -- --ignored --nocapture --exact desktop_captures::desktop::camera_presets_on_the_windows_desktop
if ($LASTEXITCODE -ne 0) {
    "verdict: FAIL (camera presets)" | Set-Content -Encoding utf8 $summary
    Write-Host "kp033_presets.ps1: FAIL"
    exit 1
}
"verdict: PASS (camera presets)" | Set-Content -Encoding utf8 $summary
Write-Host "kp033_presets.ps1: all captures in $($paths.out)"
exit 0
