# The backbox-display captures on the Windows desktop (the Windows
# counterpart of scripts/windowed/kp115_backbox.sh): builds the grey-box
# bundle and the release pin_app, writes the Standard view's projected
# display and translite boxes at 1280x720 (the GPU test
# kp115_impl_windowed_regions, on Direct3D 12), then runs the windowed test
# `backbox_displays_on_the_windows_desktop` (crates/pin_app/tests/windowed,
# desktop_captures.rs) on the real desktop:
#
#   powershell -ExecutionPolicy Bypass -File scripts/windowed/kp115_backbox.ps1 -OutDir <dir> [-SettleS 4]
#
# Captures (PNG), as kp115_backbox.sh: a_default_standard.png,
# b_show_pip.png, c_full_machine.png, d_attract.png, d_game.png,
# e_multi.png, regions.txt and each run's app_<run>.log. Checks (the run
# fails when one does): no capture is blank; the backglass and score PiP
# rectangles of b differ from a's; both PiP rectangles of e differ from a's;
# the display-quad box of d_game differs from d_attract's; the multi-mode
# app is still running when captured. The regions assume a 1280x720 client
# area (the app's window on a 1280x720 desktop).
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
$paths = Get-KpPaths $OutDir "kp115-windows"
Clear-KpMinGw "kp115_backbox.ps1"
$env:CARGO_TARGET_DIR = $paths.target
New-Item -ItemType Directory -Force -Path $paths.out | Out-Null
$summary = Join-Path $paths.out "summary.txt"
Remove-Item -Force -ErrorAction SilentlyContinue $summary

Build-KpGreybox $summary $paths.bundle
Invoke-KpStep $summary "cargo build --release -p pin_app failed" {
    cargo build --release -p pin_app
}

$env:WGPU_BACKEND = "dx12"
$regions = Join-Path $paths.out "regions.txt"
Remove-Item -Force -ErrorAction SilentlyContinue $regions
$env:KP115_REGIONS = $regions
$env:PIN_REQUIRE_GPU = "1"
Invoke-KpStep $summary "the regions GPU test failed" {
    cargo test -p pin_app --features gpu-tests --test kp115_impl_backbox_gpu kp115_impl_windowed_regions -- --exact
}
Remove-Item Env:KP115_REGIONS
Remove-Item Env:PIN_REQUIRE_GPU
if (-not (Test-Path -PathType Leaf $regions)) {
    "verdict: FAIL (windowed setup: no regions written)" | Set-Content -Encoding utf8 $summary
    exit 1
}

$env:KP_GREYBOX_BUNDLE = $paths.bundle
$env:KP_PIN_APP = $paths.app
$env:KP_WINDOWED_OUT = $paths.out
$env:KP_BACKBOX_REGIONS = $regions
$env:KP_CAPTURE_SETTLE_S = "$SettleS"
Remove-Item Env:PIN_FORCE_FALLBACK_ADAPTER -ErrorAction SilentlyContinue
cargo test --release -p pin_app --test windowed -- --ignored --nocapture --exact desktop_captures::desktop::backbox_displays_on_the_windows_desktop
if ($LASTEXITCODE -ne 0) {
    "verdict: FAIL (backbox displays)" | Set-Content -Encoding utf8 $summary
    Write-Host "kp115_backbox.ps1: FAIL"
    exit 1
}
"verdict: PASS (backbox displays)" | Set-Content -Encoding utf8 $summary
Write-Host "kp115_backbox.ps1: all checks passed; captures in $($paths.out)"
exit 0
