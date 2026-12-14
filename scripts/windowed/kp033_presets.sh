#!/bin/sh
# The whole-machine windowed evidence of #114 KP-033 (SPEC §7.1 REQ-VIEW-001,
# REQ-VIEW-005; PROCESS.md R12): builds the grey-box bundle and the release
# pin_app, runs the app under its own Xvfb on lavapipe, selects every camera
# preset and captures the X root window (the app's presented frames, not a
# readback):
#   scripts/windowed/kp033_presets.sh <out_dir>
# Captures (PNG, never committed):
#   <out_dir>/preset_<NN>_<name>.png   NN 01..12: F1..F12 (REQ-CAM-001 order),
#                                      13 custom and 14 cabinet (config.toml
#                                      `camera_preset`, one app start each)
#   <out_dir>/held_none.png            Standard, no key held
#   <out_dir>/held_left_flipper.png    Standard, left flipper key held
#   <out_dir>/launch_idle.png          Right Three-Quarter, game started (Start,
#                                      `1`), no key held: the launch reference
#   <out_dir>/held_launch.png          Right Three-Quarter, Space held:
#                                      the first of a burst of up to four
#                                      captures 70 ms apart that differs from
#                                      launch_idle.png (the plunger pulse)
#   <out_dir>/app_<run>.log            each run's stderr
# Exits non-zero when a tool is missing, the app does not present a frame
# within 120 s, a capture is blank (one flat colour), or no launch capture
# differs from launch_idle.png.
# Keys go through xdotool when it is installed, else through XTest from a
# python3 ctypes helper (libXtst); captures through xwd + convert, else
# ImageMagick import.
# Environment: CARGO_TARGET_DIR (default <repo>/target), KP_GREYBOX_BUNDLE
# (default <target>/greybox), LP_NUM_THREADS (default 2), KP033_SETTLE_S
# (seconds to wait after a preset switch, default 4).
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
app=$target/release/pin_app
settle=${KP033_SETTLE_S:-4}
for tool in Xvfb convert; do
  command -v "$tool" >/dev/null 2>&1 || {
    echo "kp033_presets.sh: $tool not found (apt-get install xvfb imagemagick)" >&2
    exit 2
  }
done
# Keys: xdotool when installed, else XTest through python3 ctypes (libXtst).
# Captures: xwd + convert when xwd is installed, else ImageMagick import.
have_xdotool=0
command -v xdotool >/dev/null 2>&1 && have_xdotool=1
have_xwd=0
command -v xwd >/dev/null 2>&1 && have_xwd=1
if [ "$have_xdotool" = 0 ]; then
  command -v python3 >/dev/null 2>&1 || {
    echo "kp033_presets.sh: neither xdotool nor python3 found" >&2
    exit 2
  }
fi
if [ "$have_xwd" = 0 ]; then
  command -v import >/dev/null 2>&1 || {
    echo "kp033_presets.sh: neither xwd nor ImageMagick import found" >&2
    exit 2
  }
fi
tables/greybox/build.sh "$bundle"
cargo build --release -p pin_app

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
  [ "$i" -le 100 ] || { echo "kp033_presets.sh: Xvfb did not start" >&2; exit 1; }
  sleep 0.1
done
DISPLAY=:$(tr -d '\n' <"$dispfile")
export DISPLAY
rm -f "$dispfile"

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
    0|0.0*) echo "kp033_presets.sh: blank capture $1 (spread $spread)" >&2; exit 1 ;;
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
      echo "kp033_presets.sh: the app did not present a frame ($log):" >&2
      tail -n 20 "$log" >&2
      exit 1
    fi
    sleep 0.1
  done
  # Focus the app's window for the key events (no window manager: the
  # pointer over the window gives it the keyboard).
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

cfg=$out/config_desktop.toml
printf 'camera_preset = "standard"\n' >"$cfg"
start_app desktop "$cfg"
n=1
for name in standard standard_low full_machine high_overhead top_down close_playfield \
  flipper_zone follow_close follow_wide left_three_quarter right_three_quarter \
  backbox_showcase; do
  key tap "F$n"
  sleep "$settle"
  capture "$out/preset_$(printf %02d "$n")_$name.png"
  n=$((n + 1))
done
# Standard again, then the held controls (REQ-VIEW-005).
key tap F1
sleep "$settle"
capture "$out/held_none.png"
key down code:50
sleep 1
capture "$out/held_left_flipper.png"
key up code:50
sleep 1
# Launch (REQ-VIEW-005): Space is the Launch cabinet switch, which the
# grey-box rules turn into a 300 ms plunger-coil pulse only during a game,
# and the auto-plunger rod moves only during that pulse (about two frames
# on lavapipe). So: Right Three-Quarter (the rod in frame, seen from the
# side so its pull shows as a change of length), Start (`1`), wait for
# the ball, take the idle reference, then hold Space and take a burst of
# captures 70 ms apart; the first that differs from the reference is
# held_launch.png. No differing capture fails the run.
key tap F11
sleep "$settle"
key tap 1
sleep 2
capture "$out/launch_idle.png"
key down space
burst=0
launched=
for k in 1 2 3 4; do
  sleep 0.07
  capture "$out/.launch_$k.png" >/dev/null
  burst=$k
  if ! convert "$out/launch_idle.png" "$out/.launch_$k.png" -metric AE \
    -compare -format '%[distortion]' info: 2>/dev/null | grep -qx '0'; then
    launched=$out/.launch_$k.png
    break
  fi
done
key up space
if [ -z "$launched" ]; then
  rm -f "$out"/.launch_*.png
  echo "kp033_presets.sh: launch: none of $burst captures differs from launch_idle.png" >&2
  exit 1
fi
mv "$launched" "$out/held_launch.png"
rm -f "$out"/.launch_*.png
changed=$(convert "$out/launch_idle.png" "$out/held_launch.png" -metric AE -compare \
  -format '%[distortion]' info: 2>/dev/null || :)
bbox=$(convert "$out/launch_idle.png" "$out/held_launch.png" -compose difference \
  -composite -colorspace Gray -threshold 2% -format '%@' info: 2>/dev/null || :)
echo "captured $out/held_launch.png (capture $burst of the burst; $changed pixels differ from launch_idle.png, within $bbox)"
stop_app

for pair in 13:custom 14:cabinet; do
  nn=${pair%%:*}
  name=${pair#*:}
  cfg=$out/config_$name.toml
  printf 'camera_preset = "%s"\n' "$name" >"$cfg"
  start_app "$name" "$cfg"
  capture "$out/preset_${nn}_$name.png"
  stop_app
done
echo "kp033_presets.sh: all captures in $out"
