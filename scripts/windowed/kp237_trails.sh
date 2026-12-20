#!/bin/sh
# The ball-trail windowed evidence of #534 KP-237 (PROCESS.md R12): builds the
# grey-box bundle and pin_app, runs the app under its own Xvfb (1280x720) on
# lavapipe with the default config, turns the trails on through the in-game
# menu (keyboard: the menu keys of the generic keyboard profile) and
# captures the X root window (the app's presented frames, not a readback):
#   scripts/windowed/kp237_trails.sh <out_dir>
# Steps: start the grey box with a fresh (missing) config.toml; capture A
# (trails off, the default); Esc opens the menu; Right Ctrl x5 moves the tab
# bar past Game and Frame pacing to Graphics (the sixth tab); Right Shift (down) to "Ball
# trails", Return turns it on; down to "Trail length", Right Ctrl x15
# (1000 ms); down to "Trail opacity", Right Ctrl x8 (1.0); down to "Trail
# colour", Left Ctrl (the last palette colour, magenta); capture M (the menu); Esc closes the menu; `1` starts a
# game; Space launches the ball; captures B and C a few hundred ms apart.
# Captures (PNG, never committed):
#   <out_dir>/a_trails_off.png   default config, attract mode
#   <out_dir>/m_menu.png         the Graphics tab with the trail rows edited
#   <out_dir>/b_trails_on.png    a game, the ball launched, trails on
#   <out_dir>/c_trails_on.png    the same a few hundred ms later
#   <out_dir>/config.toml        the settings file the app wrote
#   <out_dir>/app_trails.log     the app's stderr
# Analytic checks (the run exits non-zero when one fails): no capture is one
# flat colour; the playfield of A has no trail-coloured (magenta) streak:
# fewer than KP237_MAX_STREAK_PX pixels with min(r, b) - g > 0.15 and
# b > 0.6 (the red start button and the lamps are not counted); B or C has
# at least KP237_MIN_TRAIL_PX more such pixels than A (the trail along the
# ball's path; both counts are printed); B differs from A in the box of B's
# trail pixels;
# the config.toml written by the app holds `[graphics.trails]` with
# `enabled = true`; the app is still running at the end.
# Keys always go through XTest from a python3 ctypes helper (libX11/libXtst)
# that fakes exactly one keycode (XKeysymToKeycode), never through xdotool:
# xdotool cannot send a bare right-hand modifier (`xdotool key Control_R`
# presses Control_L then Control_R, `Shift_R` presses Shift_L then Shift_R),
# so the menu's Left/Right/Up/Down (LCtrl/RCtrl/LShift/RShift) would cancel
# and the menu would never reach the Graphics trail rows. xdotool is used only
# to find and activate the app window; captures through xwd + convert, else
# ImageMagick import (helpers copied from kp115_backbox.sh).
# Environment: CARGO_TARGET_DIR (default <repo>/target), KP_GREYBOX_BUNDLE
# (default <target>/greybox), LP_NUM_THREADS (default 2), KP237_SETTLE_S
# (seconds to wait after a key that changes the view, default 3),
# KP237_PROFILE (`release`, the default, or `dev`), KP237_MIN_TRAIL_PX
# (default 150), KP237_MAX_STREAK_PX (default 150).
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
profile=${KP237_PROFILE:-release}
case $profile in
  release) app=$target/release/pin_app profile_flag=--release ;;
  dev) app=$target/debug/pin_app profile_flag= ;;
  *) echo "kp237_trails.sh: KP237_PROFILE must be release or dev" >&2; exit 2 ;;
esac
settle=${KP237_SETTLE_S:-3}
min_trail=${KP237_MIN_TRAIL_PX:-150}
max_streak=${KP237_MAX_STREAK_PX:-150}
for tool in Xvfb convert compare; do
  command -v "$tool" >/dev/null 2>&1 || {
    echo "kp237_trails.sh: $tool not found (apt-get install xvfb imagemagick)" >&2
    exit 2
  }
done
have_xdotool=0
command -v xdotool >/dev/null 2>&1 && have_xdotool=1
have_xwd=0
command -v xwd >/dev/null 2>&1 && have_xwd=1
command -v python3 >/dev/null 2>&1 || {
  echo "kp237_trails.sh: python3 not found (the XTest key helper)" >&2
  exit 2
}
if [ "$have_xwd" = 0 ]; then
  command -v import >/dev/null 2>&1 || {
    echo "kp237_trails.sh: neither xwd nor ImageMagick import found" >&2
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
  [ "$i" -le 100 ] || { echo "kp237_trails.sh: Xvfb did not start" >&2; exit 1; }
  sleep 0.1
done
DISPLAY=:$(tr -d '\n' <"$dispfile")
export DISPLAY
rm -f "$dispfile"

# The XTest helper used for every key (never xdotool, see the header): `xtest.py <down|up|tap> <key>`, key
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
# key <down|up|tap> <key>: one synthetic key event, exactly one keycode (XTest).
key() {
  python3 -I "$xtest_py" "$1" "$2"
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
    0|0.0*) echo "kp237_trails.sh: blank capture $1 (spread $spread)" >&2; exit 1 ;;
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
      echo "kp237_trails.sh: the app did not present a frame ($log):" >&2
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

# press <key> [n]: taps a menu key n times (default 1), 0.3 s apart.
press() {
  n=${2:-1}
  while [ "$n" -gt 0 ]; do
    key tap "$1"
    sleep 0.3
    n=$((n - 1))
  done
}

# The trail's magenta over the playfield: red and blue well above green,
# blue bright (a red lamp or button is not counted).
trail_fx='(min(r,b)-g)>0.15 && b>0.6'

# trail_px <png>: trail-coloured pixels of the playfield area (the window
# without the right-hand quarter, where the score and backglass PiPs sit).
trail_px() {
  convert "$1" -crop 960x720+0+0 +repage -fx "$trail_fx" \
    -format '%[fx:round(mean*w*h)]' info:
}

cfg=$out/config.toml
rm -f "$cfg" "$cfg.bak"
start_app trails "$cfg"
capture "$out/a_trails_off.png"

# The menu: Graphics tab, trails on, 1000 ms, opacity 1, magenta.
press Escape
sleep 1
press Control_R 5
press Shift_R
press Return
press Shift_R
press Control_R 15
press Shift_R
press Control_R 8
press Shift_R
press Control_L
sleep 1
capture "$out/m_menu.png"
press Escape
sleep "$settle"

# A game: start, wait for the served ball, launch.
key tap 1
sleep 3
key down space
sleep 0.4
key up space
sleep 0.3
capture "$out/b_trails_on.png"
sleep 0.1
capture "$out/c_trails_on.png"
kill -0 "$app_pid" 2>/dev/null || { echo "kp237_trails.sh: the app ended" >&2; exit 1; }
sleep 1
kill -0 "$app_pid" 2>/dev/null || { echo "kp237_trails.sh: the app crashed" >&2; exit 1; }

# The settings file the app saved (on its I/O worker) after the edits.
i=0
until [ -s "$cfg" ] && grep -q '^enabled = true' "$cfg"; do
  i=$((i + 1))
  [ "$i" -le 50 ] || break
  sleep 0.1
done
echo "--- config.toml written by the app:"
cat "$cfg" 2>/dev/null || :
echo "---"
stop_app

fail=0
grep -q '^\[graphics.trails\]' "$cfg" || { echo "kp237_trails.sh: no [graphics.trails] in config.toml" >&2; fail=1; }
awk '/^\[/{s=$0} s=="[graphics.trails]" && /^enabled = true/{f=1} END{exit !f}' "$cfg" ||
  { echo "kp237_trails.sh: [graphics.trails] enabled = true missing" >&2; fail=1; }
a=$(trail_px "$out/a_trails_off.png")
b=$(trail_px "$out/b_trails_on.png")
c=$(trail_px "$out/c_trails_on.png")
echo "trail-coloured pixels: A $a, B $b, C $c (A must be < $max_streak; B or C at least $min_trail more than A)"
[ "$a" -lt "$max_streak" ] || { echo "kp237_trails.sh: A has a trail-coloured streak" >&2; fail=1; }
most=$b
[ "$c" -gt "$most" ] && most=$c
[ "$most" -ge $((a + min_trail)) ] || { echo "kp237_trails.sh: neither B nor C shows a trail" >&2; fail=1; }
# Where B's trail pixels are, B differs from A.
bbox=$(convert "$out/b_trails_on.png" -crop 960x720+0+0 +repage -fx "$trail_fx" \
  -format '%@' info: 2>/dev/null || :)
echo "B trail-coloured box: $bbox"
case $bbox in
  0x0*|'') echo "kp237_trails.sh: B has no trail box" >&2; fail=1 ;;
  *)
    n=$(diff_px "$out/a_trails_off.png" "$out/b_trails_on.png" "$bbox")
    echo "B vs A in the trail box: $n pixels differ"
    case $n in ''|0) echo "kp237_trails.sh: B equals A along the path" >&2; fail=1 ;; esac
    ;;
esac
if [ "$fail" != 0 ]; then
  if ! awk '/^\[/{s=$0} s=="[graphics.trails]" && /^enabled = true/{f=1} END{exit !f}' "$cfg" 2>/dev/null; then
    echo "kp237_trails.sh: hint: the menu key sequence did not reach the Graphics trail rows (see $out/m_menu.png); check that each key sends exactly one keycode" >&2
  fi
  exit 1
fi
echo "kp237_trails.sh: all checks passed; captures in $out"
