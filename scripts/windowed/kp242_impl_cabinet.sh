#!/bin/sh
# The cabinet-layout windowed evidence of #539 KP-242 (PROCESS.md R12,
# Implementer): builds the grey-box bundle and pin_app (release, or
# KP242_PROFILE=dev for the dev profile), runs the app under its own Xvfb
# (1280x1024) on lavapipe with three mocked displays (PIN_MOCK_DISPLAYS)
# and captures the X root window (the app's presented frames):
#   scripts/windowed/kp242_impl_cabinet.sh <out_dir>
# Displays (inside the 1280x1024 screen):
#   0 playfield  540x960  at (0, 0)     reported 300x533 mm
#   1 backglass  640x480  at (600, 0)
#   2 score      640x160  at (600, 560)
# Run A: display_mode = "multi" with the three monitors, no [cabinet]
#   (no transform): frame_cabinet_a_plain.png.
# Run B: the same plus [cabinet] playfield_rotation = 90,
#   backglass_rotation = 180, score_mirror = true:
#   frame_cabinet_b_rotated.png; then Esc, Right Ctrl x4 (to the Cabinet
#   tab), Right Shift x2 (focus on "Layout preset"):
#   frame_cabinet_c_menu.png.
# Checks (each failure exits non-zero):
#   1. stderr: one window line per display at the mocked bounds with the
#      configured rotation / mirror, and "pin_app: camera: Cabinet" (the
#      Cabinet camera is the cabinet-mode default) in both runs;
#   2. every window region is not one flat colour and the gaps between the
#      windows are black (nothing drawn outside the mocked bounds);
#   3. backglass: B's region vs A's region rotated 180 has a mean |diff|
#      below MATCH_MAX and below B vs A unrotated;
#   4. score: B's region vs A's region mirrored (flop) likewise;
#   5. playfield: both runs are at true scale (the mocked 300x533 mm panel)
#      around the plan centre, so B's centred 540x540 square is A's turned
#      90 clockwise: mean |diff| below MATCH_MAX and below the 270 and the
#      unturned comparisons;
#   6. the menu capture differs from B in the playfield window (the
#      Cabinet tab is drawn).
# Every capture is <out_dir>/frame_cabinet_*.png; the measured values and
# the result go to <out_dir>/cabinet_summary.txt (also appended to
# $GITHUB_STEP_SUMMARY when set); the app's stderr and configs stay in
# <out_dir>/kp242/. Keys go through xdotool when installed, else XTest from
# a python3 ctypes helper; captures through ImageMagick import (xwd + convert
# when xwd is installed).
# Environment: CARGO_TARGET_DIR (default <repo>/target), KP_GREYBOX_BUNDLE
# (default <target>/greybox), KP242_PROFILE (release | dev, default
# release), LP_NUM_THREADS (default 2).
set -eu
if [ "$#" -ne 1 ]; then
  echo "usage: $0 <out_dir>" >&2
  exit 2
fi
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"
mkdir -p "$1"
out=$(cd "$1" && pwd)
work=$out/kp242
mkdir -p "$work"
target=${CARGO_TARGET_DIR:-$root/target}
case $target in
  /*) ;;
  *) target=$root/$target ;;
esac
export CARGO_TARGET_DIR="$target"
bundle=${KP_GREYBOX_BUNDLE:-$target/greybox}
case $bundle in
  /*) ;;
  *) bundle=$root/$bundle ;;
esac
profile=${KP242_PROFILE:-release}
case $profile in
  release) app=$target/release/pin_app ;;
  dev) app=$target/debug/pin_app ;;
  *)
    echo "kp242_impl_cabinet.sh: KP242_PROFILE must be release or dev" >&2
    exit 2
    ;;
esac
summary=$out/cabinet_summary.txt
rm -f "$summary" "$out"/frame_cabinet_*.png
for tool in Xvfb convert compare python3; do
  command -v "$tool" >/dev/null 2>&1 || {
    echo "kp242_impl_cabinet.sh: $tool not found (apt-get install xvfb imagemagick python3)" >&2
    exit 2
  }
done
have_xdotool=0
command -v xdotool >/dev/null 2>&1 && have_xdotool=1
have_xwd=0
command -v xwd >/dev/null 2>&1 && have_xwd=1
if [ "$have_xwd" = 0 ]; then
  command -v import >/dev/null 2>&1 || {
    echo "kp242_impl_cabinet.sh: neither xwd nor ImageMagick import found" >&2
    exit 2
  }
fi
tables/greybox/build.sh "$bundle"
if [ "$profile" = release ]; then
  cargo build --release -p pin_app
else
  cargo build -p pin_app
fi

export LP_NUM_THREADS="${LP_NUM_THREADS:-2}"
export WGPU_BACKEND=vulkan
export PIN_FORCE_FALLBACK_ADAPTER=1
export SDL_VIDEODRIVER=x11
export SDL_AUDIO_DRIVER=dummy
export PIN_MOCK_DISPLAYS="540x960+0+0@60/300x533,640x480+600+0@60,640x160+600+560@60"

# Mean |diff| (0..1, per channel) below which a transformed region counts
# as the same picture: the attract-mode lamps and the score animate
# between the two runs, and the playfield comparison resamples.
MATCH_MAX=0.08
# Mean of a gap region (0..1) below which it counts as black.
GAP_MAX=0.01

pf_geo=540x960+0+0
bg_geo=640x480+600+0
sc_geo=640x160+600+560

xvfb_pid=
app_pid=
cleanup() {
  if [ -n "$app_pid" ]; then kill "$app_pid" 2>/dev/null || :; fi
  if [ -n "$xvfb_pid" ]; then kill "$xvfb_pid" 2>/dev/null || :; fi
  if [ -n "${xtest_py:-}" ]; then rm -f "$xtest_py" || :; fi
}
trap cleanup EXIT INT TERM

fail() {
  echo "kp242_impl_cabinet.sh: FAIL: $*" >&2
  {
    echo "result: FAIL"
    echo "reason: $*"
  } >>"$summary"
  if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
    {
      echo "### Windowed cabinet layout run (KP-242)"
      echo '```'
      cat "$summary"
      echo '```'
    } >>"$GITHUB_STEP_SUMMARY" || :
  fi
  exit 1
}

note() {
  echo "$*"
  echo "$*" >>"$summary"
}

dispfile=$work/.display
rm -f "$dispfile"
Xvfb -displayfd 3 -screen 0 1280x1024x24 -nolisten tcp 3>"$dispfile" 2>/dev/null &
xvfb_pid=$!
i=0
while [ ! -s "$dispfile" ]; do
  i=$((i + 1))
  [ "$i" -le 100 ] || { echo "kp242_impl_cabinet.sh: Xvfb did not start" >&2; exit 1; }
  sleep 0.1
done
DISPLAY=:$(tr -d '\n' <"$dispfile")
export DISPLAY
rm -f "$dispfile"

xtest_py=$(mktemp)
cat >"$xtest_py" <<'PY'
import ctypes, sys, time
x11 = ctypes.CDLL("libX11.so.6")
xt = ctypes.CDLL("libXtst.so.6")
x11.XOpenDisplay.restype = ctypes.c_void_p
x11.XStringToKeysym.restype = ctypes.c_ulong
x11.XKeysymToKeycode.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
xt.XTestFakeKeyEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_int, ctypes.c_ulong]
xt.XTestFakeMotionEvent.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_ulong]
x11.XFlush.argtypes = [ctypes.c_void_p]
x11.XCloseDisplay.argtypes = [ctypes.c_void_p]
d = x11.XOpenDisplay(None)
if not d:
    sys.exit("cannot open the X display")
key = sys.argv[1]
code = x11.XKeysymToKeycode(d, x11.XStringToKeysym(key.encode()))
if code == 0:
    sys.exit("unknown key " + key)
xt.XTestFakeMotionEvent(d, -1, 270, 480, 0)
xt.XTestFakeKeyEvent(d, code, 1, 0)
x11.XFlush(d)
time.sleep(0.1)
xt.XTestFakeKeyEvent(d, code, 0, 0)
x11.XFlush(d)
x11.XCloseDisplay(d)
PY
# tap <keysym>: one synthetic key press and release.
tap() {
  if [ "$have_xdotool" = 1 ]; then
    xdotool key "$1"
  else
    python3 -I "$xtest_py" "$1"
  fi
  sleep 0.3
}

capture() {
  if [ "$have_xwd" = 1 ]; then
    xwd -root -silent | convert xwd:- "$1"
  else
    import -window root "$1"
  fi
  echo "captured $1"
}

# region <capture> <geometry> <file>: crops a region.
region() {
  convert "$1" -crop "$2" +repage "$3"
}

# spread <file>: grey maxima - minima (0 = one flat colour).
spread() {
  convert "$1" -colorspace Gray -format '%[fx:maxima-minima]' info:
}

# mean <file>: mean of all channels (0..1).
mean() {
  convert "$1" -format '%[fx:mean]' info:
}

# mad <a> <b>: mean |a - b| over all channels (0..1); same size.
mad() {
  convert "$1" "$2" -compose difference -composite -format '%[fx:mean]' info:
}

lt() { awk -v a="$1" -v b="$2" 'BEGIN { exit !(a < b) }'; }

start_app() {
  log=$work/app_$1.log
  : >"$log"
  # The latency trace prints "first frame presented" (the start marker).
  "$app" --table "$bundle" --config "$2" --latency-trace "$work/trace_$1.csv" \
    --run-ms 600000 2>"$log" >/dev/null &
  app_pid=$!
  i=0
  until grep -q "first frame presented" "$log"; do
    i=$((i + 1))
    if [ "$i" -gt 1800 ] || ! kill -0 "$app_pid" 2>/dev/null; then
      tail -n 20 "$log" >&2
      fail "the app did not present a frame ($log)"
    fi
    sleep 0.1
  done
}

stop_app() {
  kill -TERM "$app_pid" 2>/dev/null || :
  i=0
  while kill -0 "$app_pid" 2>/dev/null; do
    i=$((i + 1))
    if [ "$i" -gt 300 ]; then
      kill -KILL "$app_pid" 2>/dev/null || :
      break
    fi
    sleep 0.1
  done
  wait "$app_pid" 2>/dev/null || :
  app_pid=
}

# expect_line <log> <text>: the log holds the exact line.
expect_line() {
  grep -qxF "$2" "$1" || fail "missing stderr line '$2' in $1"
  note "stderr: $2"
}

: >"$summary"
note "kp242_impl_cabinet.sh: cabinet layout windowed evidence (Xvfb 1280x1024, $profile pin_app)"
note "PIN_MOCK_DISPLAYS=$PIN_MOCK_DISPLAYS"

base='display_mode = "multi"
playfield_display = 0
backglass_display = 1
score_display_monitor = 2
'
cfg_a=$work/config_plain.toml
printf '%s' "$base" >"$cfg_a"
cfg_b=$work/config_rotated.toml
printf '%s[cabinet]\nplayfield_rotation = 90\nbackglass_rotation = 180\nscore_mirror = true\n' \
  "$base" >"$cfg_b"

# ---------------------------------------------------------------- run A
start_app plain "$cfg_a"
sleep 4
capture "$out/frame_cabinet_a_plain.png"
stop_app
log_a=$work/app_plain.log
grep -q "PIN_MOCK_DISPLAYS ignored" "$log_a" && fail "the mock displays were ignored"
expect_line "$log_a" "pin_app: window 0: Playfield at 0,0 540x960 rotation=0 mirror=false"
expect_line "$log_a" "pin_app: window 1: Backglass at 600,0 640x480 rotation=0 mirror=false"
expect_line "$log_a" "pin_app: window 2: Score at 600,560 640x160 rotation=0 mirror=false"
expect_line "$log_a" "pin_app: camera: Cabinet"

# ---------------------------------------------------------------- run B
start_app rotated "$cfg_b"
sleep 4
capture "$out/frame_cabinet_b_rotated.png"
# The menu's Cabinet tab (Esc, then the right upper flipper to the tab,
# the right flipper down to the "Layout preset" row).
tap Escape
for _ in 1 2 3 4; do tap Control_R; done
tap Shift_R
tap Shift_R
sleep 1
capture "$out/frame_cabinet_c_menu.png"
stop_app
log_b=$work/app_rotated.log
expect_line "$log_b" "pin_app: window 0: Playfield at 0,0 540x960 rotation=90 mirror=false"
expect_line "$log_b" "pin_app: window 1: Backglass at 600,0 640x480 rotation=180 mirror=false"
expect_line "$log_b" "pin_app: window 2: Score at 600,560 640x160 rotation=0 mirror=true"
expect_line "$log_b" "pin_app: camera: Cabinet"

a=$out/frame_cabinet_a_plain.png
b=$out/frame_cabinet_b_rotated.png
c=$out/frame_cabinet_c_menu.png

# 2. Windows at the mocked bounds: non-flat regions, black gaps.
for shot in "$a" "$b"; do
  for geo in "$pf_geo" "$bg_geo" "$sc_geo"; do
    region "$shot" "$geo" "$work/.r.png"
    s=$(spread "$work/.r.png")
    case $s in
      0 | 0.0*) fail "$(basename "$shot") region $geo is one flat colour" ;;
    esac
  done
  for gap in 60x1024+540+0 640x80+600+480 640x304+600+720 540x64+0+960 40x1024+1240+0; do
    region "$shot" "$gap" "$work/.g.png"
    g=$(mean "$work/.g.png")
    lt "$g" "$GAP_MAX" || fail "$(basename "$shot") gap $gap is not black (mean $g)"
  done
done
note "check: windows at the mocked bounds (non-flat regions, black gaps < $GAP_MAX): ok"

# 3. Backglass rotated 180.
region "$a" "$bg_geo" "$work/bg_a.png"
region "$b" "$bg_geo" "$work/bg_b.png"
convert "$work/bg_a.png" -rotate 180 "$work/bg_a_rot.png"
d_rot=$(mad "$work/bg_b.png" "$work/bg_a_rot.png")
d_plain=$(mad "$work/bg_b.png" "$work/bg_a.png")
note "backglass: B vs A rotated 180: $d_rot; B vs A unrotated: $d_plain"
lt "$d_rot" "$MATCH_MAX" || fail "backglass is not A rotated 180 ($d_rot >= $MATCH_MAX)"
lt "$d_rot" "$d_plain" || fail "backglass B is closer to unrotated A ($d_rot >= $d_plain)"

# 4. Score mirrored.
region "$a" "$sc_geo" "$work/sc_a.png"
region "$b" "$sc_geo" "$work/sc_b.png"
convert "$work/sc_a.png" -flop "$work/sc_a_flop.png"
d_flop=$(mad "$work/sc_b.png" "$work/sc_a_flop.png")
d_plain=$(mad "$work/sc_b.png" "$work/sc_a.png")
note "score: B vs A mirrored: $d_flop; B vs A unmirrored: $d_plain"
lt "$d_flop" "$MATCH_MAX" || fail "score is not A mirrored ($d_flop >= $MATCH_MAX)"
lt "$d_flop" "$d_plain" || fail "score B is closer to unmirrored A ($d_flop >= $d_plain)"

# 5. Playfield: the Cabinet camera turned 90. The playfield panel reports
# 300 x 533 mm, so both runs are at true scale (540 px / 300 mm = 960 px /
# 533 mm = 1.8 px/mm) around the plan centre, same eye: B is A turned 90
# clockwise where their windows overlap, the centred 540 x 540 square
# (300 x 300 mm of the playfield). No resampling.
region "$a" 540x540+0+210 "$work/pf_a_sq.png"
region "$b" 540x540+0+210 "$work/pf_b_sq.png"
convert "$work/pf_a_sq.png" -rotate 90 "$work/pf_a_rot90.png"
convert "$work/pf_a_sq.png" -rotate 270 "$work/pf_a_rot270.png"
d90=$(mad "$work/pf_b_sq.png" "$work/pf_a_rot90.png")
d270=$(mad "$work/pf_b_sq.png" "$work/pf_a_rot270.png")
d0=$(mad "$work/pf_b_sq.png" "$work/pf_a_sq.png")
note "playfield (centre 540x540): B vs A turned 90 cw: $d90; vs 270: $d270; vs unturned: $d0"
lt "$d90" "$MATCH_MAX" || fail "playfield is not A turned 90 ($d90 >= $MATCH_MAX)"
lt "$d90" "$d270" || fail "playfield turned the wrong way ($d90 >= $d270)"
lt "$d90" "$d0" || fail "playfield not turned ($d90 >= $d0)"

# 6. The menu's Cabinet tab is drawn over the playfield window.
region "$b" "$pf_geo" "$work/pf_b.png"
region "$c" "$pf_geo" "$work/pf_c.png"
d_menu=$(mad "$work/pf_c.png" "$work/pf_b.png")
note "menu: playfield window with the Cabinet tab vs B: $d_menu"
lt 0.01 "$d_menu" || fail "the menu capture equals the game capture"

note "result: PASS"
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  {
    echo "### Windowed cabinet layout run (KP-242)"
    echo '```'
    cat "$summary"
    echo '```'
  } >>"$GITHUB_STEP_SUMMARY" || :
fi
