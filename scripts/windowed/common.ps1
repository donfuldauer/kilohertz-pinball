# Shared setup of the Windows windowed scripts (dot-sourced by run.ps1,
# kp033_presets.ps1 and kp115_backbox.ps1): paths, the MinGW compiler guard,
# the grey-box bundle and the release app.
#
# The grey-box bundle is built by tables/greybox/build.sh itself, run through
# the POSIX sh of Git for Windows when one is found (Get-KpPosixShell), so
# the Windows scripts cannot drift from the shell build. Only without that
# sh do they run Build-GreyboxSteps, a transcription of build.sh's steps; the
# windowed test `greybox_build_steps_match_build_sh` fails when the two
# disagree.

$KpRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path

function Resolve-KpPath([string]$p) {
    if ([System.IO.Path]::IsPathRooted($p)) { return $p }
    return (Join-Path $KpRoot $p)
}

# The target, out, bundle and app paths; $DefaultOut names the out directory
# under the target when -OutDir is empty.
function Get-KpPaths([string]$OutDir, [string]$DefaultOut) {
    $target = if ($env:CARGO_TARGET_DIR) { Resolve-KpPath $env:CARGO_TARGET_DIR } else { Join-Path $KpRoot "target" }
    $out = if ($OutDir) { Resolve-KpPath $OutDir } else { Join-Path $target $DefaultOut }
    $bundle = if ($env:KP_GREYBOX_BUNDLE) { Resolve-KpPath $env:KP_GREYBOX_BUNDLE } else { Join-Path $target "greybox" }
    return @{
        target = $target
        out    = $out
        bundle = $bundle
        app    = (Join-Path $target "release\pin_app.exe")
    }
}

# A CC or CXX naming a MinGW gcc breaks the MSVC build of the Lua and SDL
# sources: cleared for this process.
function Clear-KpMinGw([string]$Script) {
    foreach ($v in @("CC", "CXX")) {
        $val = [Environment]::GetEnvironmentVariable($v)
        if ($val -and $val -match "gcc|g\+\+") {
            Write-Host "${Script}: clearing $v=$val for this run (MinGW compiler; the build needs MSVC)"
            [Environment]::SetEnvironmentVariable($v, $null)
        }
    }
}

# The sh.exe of Git for Windows (never WSL's bash), or $null.
function Get-KpPosixShell {
    $cands = @()
    $sh = Get-Command sh.exe -ErrorAction SilentlyContinue
    if ($sh) { $cands += $sh.Source }
    $git = Get-Command git.exe -ErrorAction SilentlyContinue
    if ($git) {
        # <git>\cmd\git.exe or <git>\bin\git.exe or <git>\mingw64\bin\git.exe
        $dir = Split-Path -Parent $git.Source
        foreach ($rel in @("..\bin\sh.exe", "..\..\bin\sh.exe", "sh.exe")) {
            $cands += (Join-Path $dir $rel)
        }
    }
    foreach ($c in $cands) {
        if ((Test-Path -PathType Leaf $c) -and ($c -notmatch "\\System32\\")) {
            return (Resolve-Path $c).Path
        }
    }
    return $null
}

# Runs $Block; on a non-zero exit writes `verdict: FAIL (windowed setup:
# $Stage)` to $Summary and exits with that status.
function Invoke-KpStep([string]$Summary, [string]$Stage, [scriptblock]$Block) {
    & $Block
    if ($LASTEXITCODE -ne 0) {
        $code = $LASTEXITCODE
        "verdict: FAIL (windowed setup: $Stage)" | Set-Content -Encoding utf8 $Summary
        Write-Error "windowed setup: $Stage" -ErrorAction Continue
        exit $code
    }
}

# build.sh's steps, for a machine without Git for Windows' sh. Keep in step
# with tables/greybox/build.sh (checked by greybox_build_steps_match_build_sh).
function Build-GreyboxSteps([string]$Summary, [string]$bundle) {
    $src = Join-Path $KpRoot "tables\greybox"
    New-Item -ItemType Directory -Force -Path $bundle | Out-Null
    Invoke-KpStep $Summary "tables/greybox: pin_tablegen failed" {
        cargo run -q -p pin_tablegen -- "$src\layout.toml" --table "$src\table.toml" --out "$bundle" --playfield-art
    }
    New-Item -ItemType Directory -Force -Path (Join-Path $bundle "display") | Out-Null
    foreach ($f in @("rules.lua", "backglass.toml", "layout.toml", "glass.toml", "cabinet.toml")) {
        Copy-Item -Force (Join-Path $src $f) $bundle
    }
    Copy-Item -Force (Join-Path $src "display\*.toml") (Join-Path $bundle "display")
    Invoke-KpStep $Summary "tables/greybox: pin_assetgen failed" {
        cargo run -q -p pin_assetgen -- --title "Grey Box" --palette "#2b2d42,#8d99ae,#ef233c" --out "$bundle" --layout "$src\layout.toml" --table "$src\table.toml" --print-density high
    }
    Invoke-KpStep $Summary "tables/greybox: pin_tablegen validate failed" {
        cargo run -q -p pin_tablegen -- validate "$bundle"
    }
}

# The grey-box bundle: tables/greybox/build.sh through Git for Windows' sh,
# else Build-GreyboxSteps. Prints which.
function Build-KpGreybox([string]$Summary, [string]$bundle) {
    $sh = Get-KpPosixShell
    if ($sh) {
        Write-Host "grey-box bundle: tables/greybox/build.sh through $sh"
        $script = (Join-Path $KpRoot "tables\greybox\build.sh") -replace "\\", "/"
        $dest = $bundle -replace "\\", "/"
        Invoke-KpStep $Summary "tables/greybox/build.sh failed" { & $sh $script $dest }
    } else {
        Write-Host "grey-box bundle: no Git for Windows sh found; running build.sh's steps"
        Build-GreyboxSteps $Summary $bundle
    }
}
