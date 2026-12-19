# The windowed latency harness on the Windows desktop (the Windows counterpart
# of scripts/windowed/run.sh): builds the grey-box bundle and the release
# pin_app, runs the Raw Input key-timestamp check once, then the 60 s driver
# (crates/pin_app/tests/windowed, `driver::win`) once per render quality on
# the real desktop with Direct3D 12, SendInput key presses and GDI captures.
# No Xvfb, xdotool, ImageMagick or lavapipe.
#
#   powershell -ExecutionPolicy Bypass -File scripts/windowed/run.ps1 [-OutDir <dir>] [-Qualities low,medium,high]
#   powershell -ExecutionPolicy Bypass -File scripts/windowed/run.ps1 -PrintPaths [-OutDir <dir>]
#
# -PrintPaths prints the resolved target, out, bundle and app paths (one
# `name=path` per line) and exits before building anything. CARGO_BUILD_TARGET
# is rejected (exit 2): the app is measured at <target>\release\pin_app.exe.
# Each quality writes <out>\<quality>\: latency_trace.csv, pin_app_stderr.log,
# pin_app_config.toml, summary.txt, frame_*.png. A setup failure (grey-box
# build, cargo build) leaves `verdict: FAIL (windowed setup: ...)` in
# <out>\summary.txt. The exit status is non-zero when any step failed.
# The run needs an unlocked interactive desktop (a physical or virtual
# display); the driver takes the foreground for the app's window, so leave the
# machine alone while it runs.
# The grey-box bundle is built by tables/greybox/build.sh through Git for
# Windows' sh when it is installed (common.ps1, Build-KpGreybox).
# Environment: KP_GREYBOX_BUNDLE, KP_WINDOWED_RUN_MS (default 60000),
# KP_WINDOWED_SEED, KP_WINDOWED_FRAME_MS, CARGO_TARGET_DIR. A CC or CXX that
# names a MinGW gcc is cleared for this process (the MSVC build of the Lua
# and SDL sources needs the MSVC compiler).
param(
    [string]$OutDir = "",
    [string[]]$Qualities = @("low", "medium", "high"),
    [switch]$PrintPaths
)
$ErrorActionPreference = "Stop"
. (Join-Path $PSScriptRoot "common.ps1")
Set-Location $KpRoot

$paths = Get-KpPaths $OutDir "windowed-windows"
$target = $paths.target
$out = $paths.out
$bundle = $paths.bundle
$app = $paths.app
if ($env:CARGO_BUILD_TARGET) {
    Write-Error "run.ps1: CARGO_BUILD_TARGET is not supported (the app is measured at $app); unset it" -ErrorAction Continue
    exit 2
}
if ($PrintPaths) {
    "target=$target"
    "out=$out"
    "bundle=$bundle"
    "app=$app"
    exit 0
}
foreach ($q in $Qualities) {
    if (@("low", "medium", "high") -notcontains $q.ToLowerInvariant()) {
        Write-Error "run.ps1: quality '$q' is not low, medium or high" -ErrorAction Continue
        exit 2
    }
}
Clear-KpMinGw "run.ps1"
$env:CARGO_TARGET_DIR = $target
New-Item -ItemType Directory -Force -Path $out | Out-Null
$summary = Join-Path $out "summary.txt"
Remove-Item -Force -ErrorAction SilentlyContinue $summary

# The grey-box bundle: tables/greybox/build.sh (common.ps1).
Build-KpGreybox $summary $bundle
Invoke-KpStep $summary "cargo build --release -p pin_app failed" {
    cargo build --release -p pin_app
}

$env:WGPU_BACKEND = "dx12"
$env:KP_GREYBOX_BUNDLE = $bundle
$env:KP_PIN_APP = $app
Remove-Item Env:PIN_FORCE_FALLBACK_ADAPTER -ErrorAction SilentlyContinue
$failed = @()

# Raw Input key timestamps: a key event's timestamp lies within 1 ms of its
# receipt on the real desktop.
cargo test --release -p pin_app --test windowed -- --ignored --nocapture --exact windows_key_timestamps_are_within_1ms_of_receipt
if ($LASTEXITCODE -ne 0) { $failed += "key timestamps" }

foreach ($q in $Qualities) {
    $q = $q.ToLowerInvariant()
    $env:KP_WINDOWED_QUALITY = $q
    $env:KP_WINDOWED_OUT = Join-Path $out $q
    Write-Host "run.ps1: windowed latency run at render quality $q -> $($env:KP_WINDOWED_OUT)"
    cargo test --release -p pin_app --test windowed -- --ignored --nocapture --exact windowed_latency_60s
    if ($LASTEXITCODE -ne 0) { $failed += "latency $q" }
}
if ($failed.Count -gt 0) {
    "verdict: FAIL ($($failed -join ', '))" | Set-Content -Encoding utf8 $summary
    Write-Host "run.ps1: FAIL ($($failed -join ', '))"
    exit 1
}
"verdict: PASS (key timestamps; latency at $($Qualities -join ', '))" | Set-Content -Encoding utf8 $summary
Write-Host "run.ps1: PASS"
exit 0
