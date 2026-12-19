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
$root = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
Set-Location $root

function Resolve-FromRoot([string]$p) {
    if ([System.IO.Path]::IsPathRooted($p)) { return $p }
    return (Join-Path $root $p)
}

$target = if ($env:CARGO_TARGET_DIR) { Resolve-FromRoot $env:CARGO_TARGET_DIR } else { Join-Path $root "target" }
$out = if ($OutDir) { Resolve-FromRoot $OutDir } else { Join-Path $target "windowed-windows" }
$bundle = if ($env:KP_GREYBOX_BUNDLE) { Resolve-FromRoot $env:KP_GREYBOX_BUNDLE } else { Join-Path $target "greybox" }
$app = Join-Path $target "release\pin_app.exe"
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
foreach ($v in @("CC", "CXX")) {
    $val = [Environment]::GetEnvironmentVariable($v)
    if ($val -and $val -match "gcc|g\+\+") {
        Write-Host "run.ps1: clearing $v=$val for this run (MinGW compiler; the build needs MSVC)"
        [Environment]::SetEnvironmentVariable($v, $null)
    }
}
$env:CARGO_TARGET_DIR = $target
New-Item -ItemType Directory -Force -Path $out | Out-Null
$summary = Join-Path $out "summary.txt"
Remove-Item -Force -ErrorAction SilentlyContinue $summary

function Invoke-Step([string]$stage, [scriptblock]$block) {
    & $block
    if ($LASTEXITCODE -ne 0) {
        "verdict: FAIL (windowed setup: $stage)" | Set-Content -Encoding utf8 $summary
        Write-Error "run.ps1: $stage" -ErrorAction Continue
        exit $LASTEXITCODE
    }
}

# The grey-box bundle: the steps of tables/greybox/build.sh.
$src = Join-Path $root "tables\greybox"
New-Item -ItemType Directory -Force -Path $bundle | Out-Null
Invoke-Step "tables/greybox: pin_tablegen failed" {
    cargo run -q -p pin_tablegen -- "$src\layout.toml" --table "$src\table.toml" --out "$bundle" --playfield-art
}
New-Item -ItemType Directory -Force -Path (Join-Path $bundle "display") | Out-Null
foreach ($f in @("rules.lua", "backglass.toml", "layout.toml", "glass.toml", "cabinet.toml")) {
    Copy-Item -Force (Join-Path $src $f) $bundle
}
Copy-Item -Force (Join-Path $src "display\*.toml") (Join-Path $bundle "display")
Invoke-Step "tables/greybox: pin_assetgen failed" {
    cargo run -q -p pin_assetgen -- --title "Grey Box" --palette "#2b2d42,#8d99ae,#ef233c" --out "$bundle" --layout "$src\layout.toml" --table "$src\table.toml" --print-density high
}
Invoke-Step "tables/greybox: pin_tablegen validate failed" {
    cargo run -q -p pin_tablegen -- validate "$bundle"
}
Invoke-Step "cargo build --release -p pin_app failed" {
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
