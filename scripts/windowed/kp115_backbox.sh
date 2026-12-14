#!/bin/sh
# The backbox-display windowed evidence of #115 KP-034 (SPEC §7.1
# REQ-VIEW-002, REQ-VIEW-003; PROCESS.md R12): builds the grey-box bundle and
# the release pin_app, runs the app under its own Xvfb (1280x720) on lavapipe
# and captures the X root window (the app's presented frames, not a
# readback):
#   scripts/windowed/kp115_backbox.sh <out_dir>
# Captures (PNG, never committed):
#   <out_dir>/a_default_standard.png   default config, Standard preset: the
#                                      backbox shows the translite and the DMD,
#                                      no PiP rectangles
#   <out_dir>/b_show_pip.png           the same with `show_pip = true`: both
#                                      PiPs drawn at their corners
#   <out_dir>/c_full_machine.png       default config, Full Machine (F3)
#   <out_dir>/d_attract.png            Standard (F1), attract mode
#   <out_dir>/d_game.png               Standard, a game started (`1`)
#   <out_dir>/e_multi.png              `display_mode = "multi"` with no monitor
#                                      assigned: the PiP fallback on the one
#                                      playfield window
#   <out_dir>/regions.txt              the projected display / translite boxes
#                                      of the Standard view (from the GPU test
#                                      kp115_impl_windowed_regions)
#   <out_dir>/app_<run>.log            each run's stderr
# Analytic checks (the run exits non-zero when one fails): no capture is one
# flat colour; the backglass PiP rectangle (top right, 320x240) and the score
# PiP rectangle (bottom right, 320x80) of b differ from the same rectangles of
# a (a draws no PiP, b draws both); the score PiP rectangle of e differs from
# a's (the fallback PiP is drawn); the display-quad box of d_game differs
# from d_attract's; the multi-mode app is still running when captured.
# Keys go through xdotool when it is installed, else through XTest from a
# python3 ctypes helper (libXtst); captures through xwd + convert, else
# ImageMagick import. (The Xvfb, key and capture helpers are copied from
# kp033_presets.sh.)
# Environment: CARGO_TARGET_DIR (default <repo>/target), KP_GREYBOX_BUNDLE
# (default <target>/greybox), LP_NUM_THREADS (default 2), KP115_SETTLE_S
# (seconds to wait after a preset switch or a key, default 4), KP115_PROFILE
# (`release`, the default, or `dev` for the debug build under
# <target>/debug, which builds faster and uses less disk).
set -eu
if [ "$#" -ne 1 ]; then
  echo "usage: $0 <out_dir>" >&2
  exit 2
fi
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"
mkdir -p "$1"
out=$(cd "$1" && pwd)
target=${CARGO_TARGET_DIR:-$root/target}
case $target in
  /*) ;;
  *) target=$root/$target ;;
esac
export CARGO_TARGET_DIR="$target"
bundle=${KP_GREYBOX_BUNDLE:-$target/greybox}
profile=${KP115_PROFILE:-release}
case $profile in
  release) app=$target/release/pin_app profile_flag=--release ;;
  dev) app=$target/debug/pin_app profile_flag= ;;
  *) echo "kp115_backbox.sh: KP115_PROFILE must be release or dev" >&2; exit 2 ;;
esac
settle=${KP115_SETTLE_S:-4}
for tool in Xvfb convert compare; do
  command -v "$tool" >/dev/null 2>&1 || {
    echo "kp115_backbox.sh: $tool not found (apt-get install xvfb imagemagick)" >&2
    exit 2
  }
done
have_xdotool=0
command -v xdotool >/dev/null 2>&1 && have_xdotool=1
have_xwd=0
command -v xwd >/dev/null 2>&1 && have_xwd=1
if [ "$have_xdotool" = 0 ]; then
  command -v python3 >/dev/null 2>&1 || {
    echo "kp115_backbox.sh: neither xdotool nor python3 found" >&2
    exit 2
  }
fi
if [ "$have_xwd" = 0 ]; then
  command -v import >/dev/null 2>&1 || {
    echo "kp115_backbox.sh: neither xwd nor ImageMagick import found" >&2
    exit 2
  }
fi
tables/greybox/build.sh "$bundle"
cargo build $profile_flag -p pin_app

export LP_NUM_THREADS="${LP_NUM_THREADS:-2}"
export WGPU_BACKEND=vulkan
export SDL_VIDEODRIVER=x11
export SDL_AUDIO_DRIVER=dummy

xvfb_pid=
app_pid=
cleanup() {
  [ -n "$app_pid" ] && kill "$app_pid" 2>/dev/null || :
  [ -n "$xvfb_pid" ] && kill "$xvfb_pid" 2>/dev/null || :
  [ -n "${xtest_py:-}" ] && rm -f "$xtest_py" || :
}
trap cleanup EXIT INT TERM

# Our own X server: Xvfb picks a free display and reports it on fd 3.
dispfile=$out/.display
rm -f "$dispfile"
Xvfb -displayfd 3 -screen 0 1280x720x24 -nolisten tcp 3>"$dispfile" 2>/dev/null &
xvfb_pid=$!
i=0
while [ ! -s "$dispfile" ]; do
  i=$((i + 1))
  [ "$i" -le 100 ] || { echo "kp115_backbox.sh: Xvfb did not start" >&2; exit 1; }
  sleep 0.1
done
DISPLAY=:$(tr -d '\n' <"$dispfile")
export DISPLAY
rm -f "$dispfile"

# The display quad's box in the Standard view at 1280x720 (the same camera
# and projection as the renderer; a GPU test, so it runs on lavapipe too).
regions=$out/regions.txt
rm -f "$regions"
KP115_REGIONS="$regions" PIN_REQUIRE_GPU=1 cargo test -p pin_app --features gpu-tests \
  --test kp115_impl_backbox_gpu kp115_impl_windowed_regions -- --exact >/dev/null
[ -s "$regions" ] || { echo "kp115_backbox.sh: no regions written" >&2; exit 1; }
display_line=$(grep '^display ' "$regions")
read -r _ dx0 dy0 dx1 dy1 _rest <<EOF
$display_line
EOF
echo "display quad box (Standard, 1280x720): x $dx0..$dx1, y $dy0..$dy1"

# The XTest helper used without xdotool: `xtest.py <down|up|tap> <key>`, key
# an X keysym name (F1, space) or `code:<n>` for a raw keycode.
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
action, key = sys.argv[1], sys.argv[2]
if key.startswith("code:"):
    code = int(key[5:])
else:
    code = x11.XKeysymToKeycode(d, x11.XStringToKeysym(key.encode()))
if code == 0:
    sys.exit("unknown key " + key)
xt.XTestFakeMotionEvent(d, -1, 640, 360, 0)
if action in ("down", "tap"):
    xt.XTestFakeKeyEvent(d, code, 1, 0)
    x11.XFlush(d)
if action == "tap":
    time.sleep(0.15)
if action in ("up", "tap"):
    xt.XTestFakeKeyEvent(d, code, 0, 0)
x11.XFlush(d)
x11.XCloseDisplay(d)
PY
# key <down|up|tap> <key>: one synthetic key event (xdotool or XTest).
key() {
  if [ "$have_xdotool" = 1 ]; then
    case $1 in
      down) xdotool keydown "${2#code:}" ;;
      up) xdotool keyup "${2#code:}" ;;
      tap) xdotool key "${2#code:}" ;;
    esac
  else
    python3 -I "$xtest_py" "$1" "$2"
  fi
}

# capture <file>: the X root as PNG; fails on a blank (single-colour) image.
capture() {
  if [ "$have_xwd" = 1 ]; then
    xwd -root -silent | convert xwd:- "$1"
  else
    import -window root "$1"
  fi
  spread=$(convert "$1" -colorspace Gray -format '%[fx:maxima-minima]' info:)
  case $spread in
    0|0.0*) echo "kp115_backbox.sh: blank capture $1 (spread $spread)" >&2; exit 1 ;;
  esac
  echo "captured $1 (grey spread $spread)"
}

# start_app <name> <config>: starts the app and waits for its first
# presented frame (the latency trace's marker line).
start_app() {
  log=$out/app_$1.log
  : >"$log"
  "$app" --table "$bundle" --config "$2" --latency-trace "$out/trace_$1.csv" \
    --run-ms 600000 2>"$log" >/dev/null &
  app_pid=$!
  i=0
  until grep -q "first frame presented" "$log"; do
    i=$((i + 1))
    if [ "$i" -gt 1200 ] || ! kill -0 "$app_pid" 2>/dev/null; then
      echo "kp115_backbox.sh: the app did not present a frame ($log):" >&2
      tail -n 20 "$log" >&2
      exit 1
    fi
    sleep 0.1
  done
  if [ "$have_xdotool" = 1 ]; then
    win=$(xdotool search --sync --onlyvisible --pid "$app_pid" 2>/dev/null | head -n 1 || :)
    [ -n "$win" ] && xdotool windowactivate "$win" 2>/dev/null || :
  fi
  sleep "$settle"
}

stop_app() {
  kill "$app_pid" 2>/dev/null || :
  wait "$app_pid" 2>/dev/null || :
  app_pid=
}

# diff_px <a> <b> <w>x<h>+<x>+<y>: pixels of the region that differ by more
# than 2 % (of full scale) between two captures.
diff_px() {
  convert "$1" -crop "$3" +repage "$out/.crop_a.png"
  convert "$2" -crop "$3" +repage "$out/.crop_b.png"
  compare -metric AE -fuzz 2% "$out/.crop_a.png" "$out/.crop_b.png" null: 2>&1 |
    sed 's/[^0-9.].*//'
  rm -f "$out/.crop_a.png" "$out/.crop_b.png"
}

# need_diff <what> <a> <b> <geometry>: fails unless the region differs.
need_diff() {
  n=$(diff_px "$2" "$3" "$4")
  echo "$1: $n pixels differ in $4"
  case $n in
    ''|0) echo "kp115_backbox.sh: $1: no difference in $4" >&2; exit 1 ;;
  esac
}

# The PiP rectangles of a 1280x720 window (pin_render::topology::pip_rect:
# 25 % of the width, 4:3 and 4:1, anchored to their corners, no margin):
# backglass top right 320x240+960+0, score bottom right 320x80+960+640.
bg_pip=320x240+960+0
score_pip=320x80+960+640

# (a) Default config, Standard: the backbox shows both displays, no PiP.
cfg=$out/config_default.toml
printf 'camera_preset = "standard"\n' >"$cfg"
start_app default "$cfg"
capture "$out/a_default_standard.png"
# (c) Full Machine.
key tap F3
sleep "$settle"
capture "$out/c_full_machine.png"
# (d) Standard in attract mode, then a game started (`1`).
key tap F1
sleep "$settle"
capture "$out/d_attract.png"
key tap 1
sleep "$settle"
capture "$out/d_game.png"
stop_app

# (b) show_pip = true: both PiPs drawn.
cfg=$out/config_show_pip.toml
printf 'camera_preset = "standard"\nshow_pip = true\n' >"$cfg"
start_app show_pip "$cfg"
capture "$out/b_show_pip.png"
stop_app

# (e) Multi-monitor mode with no monitor assigned: one playfield window,
# the displays fall back to PiPs (REQ-VIEW-003: no backbox textures).
cfg=$out/config_multi.toml
printf 'display_mode = "multi"\ncamera_preset = "standard"\n' >"$cfg"
start_app multi "$cfg"
capture "$out/e_multi.png"
kill -0 "$app_pid" 2>/dev/null || { echo "kp115_backbox.sh: multi run ended" >&2; exit 1; }
sleep 2
kill -0 "$app_pid" 2>/dev/null || { echo "kp115_backbox.sh: multi run crashed" >&2; exit 1; }
stop_app

need_diff "backglass PiP, b vs a" "$out/a_default_standard.png" "$out/b_show_pip.png" "$bg_pip"
need_diff "score PiP, b vs a" "$out/a_default_standard.png" "$out/b_show_pip.png" "$score_pip"
need_diff "score PiP fallback, e vs a" "$out/a_default_standard.png" "$out/e_multi.png" "$score_pip"
need_diff "backglass PiP fallback, e vs a" "$out/a_default_standard.png" "$out/e_multi.png" "$bg_pip"
dgeo=$((dx1 - dx0))x$((dy1 - dy0))+$dx0+$dy0
need_diff "display quad, game vs attract" "$out/d_attract.png" "$out/d_game.png" "$dgeo"
echo "kp115_backbox.sh: all checks passed; captures in $out"
