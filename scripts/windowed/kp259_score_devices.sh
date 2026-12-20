#!/bin/sh
# The score-device windowed evidence of #564 KP-259 (PROCESS.md R12): the real
# release pin_app under its own Xvfb (1280x720) on lavapipe shows a grey-box
# bundle whose LCD score view is the fixture
# scripts/windowed/fixtures/kp259/scene_score.toml (a score_lamps bank, a
# customised reel bank and a row per segment technology: seven-segment
# led_red, vfd_blue_green and vfd_green, alphanumeric plasma_orange):
#   scripts/windowed/kp259_score_devices.sh <out_dir>
# The bundle copy (<out_dir>/bundle) is patched: backglass.toml
# `[score_display] mode = "lcd"`, display/scene_score.toml replaced by the
# fixture, and rules.lua starts every game at 407,350 points so the captured
# frame shows a known, non-zero score (`score, ball = 0, 1` in start_game
# becomes `score, ball = 407350, 1`; the served ball rests in the shooter lane,
# so nothing scores before the capture). The app config shows the score PiP
# across the bottom of the window (score_pip width_fraction 1.0) so the
# 16:9 LCD is large enough to measure.
# Captures (PNG, never committed):
#   <out_dir>/attract.png         before the game (attract scene)
#   <out_dir>/score_devices.png   a game started (`1`): the fixture score view
#   <out_dir>/score_lcd.png       the LCD rectangle cropped from score_devices.png
#   <out_dir>/summary.txt         the frame checks and their numbers
#   <out_dir>/app_<run>.log       the run's stderr
# Frame checks (the script exits non-zero when one fails): no capture is one
# flat colour; the LCD rectangle (the fixture background #0c0c14, found in the
# capture) is about 16:9; each technology row holds pixels dominated by its
# hue (red, blue-green, green, orange) and that hue is the row's most common of
# the four; the lamp bank holds both lit-colour (#ffd678) and unlit-colour
# (#3a2c18) lamp pixels and exactly the lamps of 407,350 are lit (4 lit discs
# of 1-9 x 10^k plus none of the "100,000" lamp); the app is still running
# when captured.
# Keys go through xdotool when it is installed, else through XTest from a
# python3 ctypes helper (libXtst); captures through xwd + convert, else
# ImageMagick import (the helpers are copied from kp115_backbox.sh).
# Environment: CARGO_TARGET_DIR (default <repo>/target), KP_GREYBOX_BUNDLE
# (default <target>/greybox; the bundle that is built, then copied),
# LP_NUM_THREADS (default 2), KP259_SETTLE_S (seconds to wait after a key,
# default 4), KP259_PROFILE (`release`, the default, or `dev`).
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
src_bundle=${KP_GREYBOX_BUNDLE:-$target/greybox}
case $src_bundle in
  /*) ;;
  *) src_bundle=$root/$src_bundle ;;
esac
profile=${KP259_PROFILE:-release}
case $profile in
  release) app=$target/release/pin_app profile_flag=--release ;;
  dev) app=$target/debug/pin_app profile_flag= ;;
  *) echo "kp259_score_devices.sh: KP259_PROFILE must be release or dev" >&2; exit 2 ;;
esac
settle=${KP259_SETTLE_S:-4}
fixture=$root/scripts/windowed/fixtures/kp259/scene_score.toml
summary=$out/summary.txt
for tool in Xvfb convert python3; do
  command -v "$tool" >/dev/null 2>&1 || {
    echo "kp259_score_devices.sh: $tool not found (apt-get install xvfb imagemagick python3)" >&2
    exit 2
  }
done
have_xdotool=0
command -v xdotool >/dev/null 2>&1 && have_xdotool=1
have_xwd=0
command -v xwd >/dev/null 2>&1 && have_xwd=1
if [ "$have_xwd" = 0 ]; then
  command -v import >/dev/null 2>&1 || {
    echo "kp259_score_devices.sh: neither xwd nor ImageMagick import found" >&2
    exit 2
  }
fi
: >"$summary"
note() {
  echo "$1"
  echo "$1" >>"$summary"
}
fail() {
  echo "kp259_score_devices.sh: FAIL: $1" >&2
  echo "FAIL: $1" >>"$summary"
  exit 1
}

tables/greybox/build.sh "$src_bundle"
cargo build $profile_flag -p pin_app

# The patched bundle copy.
bundle=$out/bundle
rm -rf "$bundle"
cp -R "$src_bundle" "$bundle"
cp "$fixture" "$bundle/display/scene_score.toml"
sed 's/^mode = "dmd"$/mode = "lcd"/' "$src_bundle/backglass.toml" >"$bundle/backglass.toml"
grep -q '^mode = "lcd"$' "$bundle/backglass.toml" || fail "backglass.toml patch (mode = \"lcd\") did not apply"
grep -q '^lcd = ' "$bundle/backglass.toml" || fail "backglass.toml has no lcd = { width, height } entry"
sed 's/^  score, ball = 0, 1$/  score, ball = 407350, 1/' "$src_bundle/rules.lua" >"$bundle/rules.lua"
grep -q '^  score, ball = 407350, 1$' "$bundle/rules.lua" || fail "rules.lua patch (start at 407350) did not apply"
note "bundle: $bundle (LCD score display, fixture scene, games start at 407350)"

export LP_NUM_THREADS="${LP_NUM_THREADS:-2}"
export WGPU_BACKEND=vulkan
export SDL_VIDEODRIVER=x11
export SDL_AUDIO_DRIVER=dummy

xvfb_pid=
app_pid=
xtest_py=
analyse_py=
cleanup() {
  [ -n "$app_pid" ] && kill "$app_pid" 2>/dev/null || :
  [ -n "$xvfb_pid" ] && kill "$xvfb_pid" 2>/dev/null || :
  [ -n "$xtest_py" ] && rm -f "$xtest_py" || :
  [ -n "$analyse_py" ] && rm -f "$analyse_py" || :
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
  [ "$i" -le 100 ] || fail "Xvfb did not start"
  sleep 0.1
done
DISPLAY=:$(tr -d '\n' <"$dispfile")
export DISPLAY
rm -f "$dispfile"

# The XTest helper used without xdotool: `xtest.py <down|up|tap> <key>`.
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
    0|0.0*) fail "blank capture $1 (spread $spread)" ;;
  esac
  note "captured $1 (grey spread $spread)"
}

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
      tail -n 20 "$log" >&2
      fail "the app did not present a frame ($log)"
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

# The score PiP across the bottom of the window (1280x320, the LCD 16:9
# inside it); the backglass PiP small at the top right.
cfg=$out/config_score_devices.toml
cat >"$cfg" <<'CFG'
camera_preset = "standard"
show_pip = true
backglass_pip = { corner = "top_right", width_fraction = 0.1 }
score_pip = { corner = "bottom_left", width_fraction = 1.0 }
CFG
start_app score_devices "$cfg"
capture "$out/attract.png"
key tap 1
sleep "$settle"
capture "$out/score_devices.png"
kill -0 "$app_pid" 2>/dev/null || fail "the app is not running at the capture"
sleep 1
kill -0 "$app_pid" 2>/dev/null || fail "the app ended after the capture"
note "app still running after the capture"
stop_app

# Frame checks on the presented frame (stdlib python: PPM via convert).
convert "$out/score_devices.png" -depth 8 "ppm:$out/.score_devices.ppm"
analyse_py=$(mktemp)
cat >"$analyse_py" <<'PY'
import colorsys, sys

ppm, summary, crop_out = sys.argv[1], sys.argv[2], sys.argv[3]
data = open(ppm, "rb").read()
# Binary PPM header: P6 <w> <h> <max> then one whitespace byte.
fields, pos = [], 0
while len(fields) < 4:
    while data[pos:pos + 1].isspace():
        pos += 1
    if data[pos:pos + 1] == b"#":
        while data[pos:pos + 1] not in (b"\n", b""):
            pos += 1
        continue
    start = pos
    while not data[pos:pos + 1].isspace():
        pos += 1
    fields.append(data[start:pos])
pos += 1
assert fields[0] == b"P6" and fields[3] == b"255", fields
w, h = int(fields[1]), int(fields[2])
px = data[pos:pos + w * h * 3]
out = open(summary, "a")
failed = []


def say(msg):
    print(msg)
    out.write(msg + "\n")


def check(ok, msg):
    say(("ok: " if ok else "FAIL: ") + msg)
    if not ok:
        failed.append(msg)


def rgb(x, y):
    i = (y * w + x) * 3
    return px[i], px[i + 1], px[i + 2]


# The LCD rectangle: the bounding box of the fixture background (#0c0c14).
BG = (12, 12, 20)
# Stray background-coloured pixels elsewhere in the frame (the small in-world
# score panel of the 3D view) must not widen the box: take the heaviest cluster of
# rows that hold many background pixels, then the heaviest cluster of
# columns that hold many background pixels within those rows.
row_n = [0] * h
col_all = []
for y in range(h):
    cols = []
    for x in range(w):
        p = rgb(x, y)
        if all(abs(p[c] - BG[c]) <= 2 for c in range(3)):
            cols.append(x)
    row_n[y] = len(cols)
    col_all.append(cols)


def best_cluster(counts, floor, gap):
    """Span of the heaviest cluster of indices with count >= floor.

    Indices closer than `gap` belong to one cluster (lit rows inside the LCD
    break up its background rows); weight is the summed count.
    """
    best, best_wt, cur, wt, last = (0, 0), -1, None, 0, None
    for i, n in enumerate(counts):
        if n < floor:
            continue
        if cur is None or i - last > gap:
            cur, wt = i, 0
        wt += n
        last = i
        if wt > best_wt:
            best, best_wt = (cur, last + 1), wt
    return best


y0, y1 = best_cluster(row_n, w // 40, 30)
col_n = [0] * w
for y in range(y0, y1):
    for x in col_all[y]:
        col_n[x] += 1
x0, x1 = best_cluster(col_n, max(1, (y1 - y0) // 10), 30)
xs = [x for y in range(y0, y1) for x in col_all[y] if x0 <= x < x1]
check(len(xs) > 2000, "fixture background found (%d px)" % len(xs))
if failed:
    sys.exit(1)
lw, lh = x1 - x0, y1 - y0
say("LCD rectangle: x %d..%d, y %d..%d (%dx%d)" % (x0, x1, y0, y1, lw, lh))
check(abs(lw / lh - 16 / 9) <= 0.12 * 16 / 9, "LCD rectangle is about 16:9 (%.3f)" % (lw / lh))
check(lh >= 150, "LCD rectangle tall enough to measure (%d px)" % lh)
open(crop_out, "w").write("%dx%d+%d+%d\n" % (lw, lh, x0, y0))


def region(fx0, fx1, fy0, fy1):
    for y in range(y0 + int(fy0 * lh), y0 + int(fy1 * lh)):
        for x in range(x0 + int(fx0 * lw), x0 + int(fx1 * lw)):
            yield x, y, rgb(x, y)


def hue_class(p):
    hh, s, v = colorsys.rgb_to_hsv(*(c / 255 for c in p))
    deg = hh * 360
    if v < 0.45 or s < 0.45:
        return None
    if deg >= 350 or deg < 16:
        return "red"
    if 24 <= deg < 45:
        return "orange"
    if 150 <= deg < 185:
        return "blue-green"
    if 90 <= deg < 140:
        return "green"
    return None


rows = [
    ("led_red", "red", 0.02, 0.22),
    ("vfd_blue_green", "blue-green", 0.26, 0.46),
    ("vfd_green", "green", 0.50, 0.70),
    ("plasma_orange", "orange", 0.74, 0.94),
]
for name, want, fy0, fy1 in rows:
    counts = {"red": 0, "orange": 0, "blue-green": 0, "green": 0}
    for _, _, p in region(0.62, 0.98, fy0, fy1):
        c = hue_class(p)
        if c:
            counts[c] += 1
    best = max(counts, key=lambda k: counts[k])
    check(counts[want] >= 40 and best == want,
          "%s row dominated by %s pixels (%s)" % (name, want, counts))

# Lamp bank: lit and unlit lamp discs; the lit discs are those of 407,350.
LIT, UNLIT = (255, 214, 120), (58, 44, 24)
lit_px, unlit_px = 0, 0
for _, _, p in region(0.02, 0.58, 0.02, 0.58):
    if all(abs(p[c] - LIT[c]) <= 14 for c in range(3)):
        lit_px += 1
    elif all(abs(p[c] - UNLIT[c]) <= 10 for c in range(3)):
        unlit_px += 1
check(lit_px >= 20, "lamp bank has lit-colour lamp pixels (%d)" % lit_px)
check(unlit_px >= 100, "lamp bank has unlit-colour lamp pixels (%d)" % unlit_px)
# Per lamp: the fixture's lamp centres (x (m - 0.5) / 9, y (row + 0.5) / 7 of
# the bank box; row 0 is the "100,000" lamp, rows 1..6 decades 10^5..10^0).
bank = (0.02, 0.02, 0.56, 0.56)
score = 407350
lamps = [("100,000", 0.5, 0.5 / 7, 5, 1)]
for row, k in enumerate(range(5, -1, -1), start=1):
    for m in range(1, 10):
        lamps.append(("%dx10^%d" % (m, k), (m - 0.5) / 9, (row + 0.5) / 7, k, m))
wrong = []
n_lit = 0
for name, fx, fy, k, m in lamps:
    cx = x0 + (bank[0] + fx * bank[2]) * lw
    cy = y0 + (bank[1] + fy * bank[3]) * lh
    r = 0.04 * bank[3] * lh if name != "100,000" else 0.055 * bank[3] * lh
    # The disc ring at 0.85 r, eight directions.
    ring = []
    for dx, dy in ((1, 0), (-1, 0), (0, 1), (0, -1), (0.7071, 0.7071), (-0.7071, 0.7071), (0.7071, -0.7071), (-0.7071, -0.7071)):
        ring.append(rgb(int(cx + 0.85 * r * dx), int(cy + 0.85 * r * dy)))
    mean = [sum(p[c] for p in ring) / len(ring) for c in range(3)]
    is_lit = sum(abs(mean[c] - LIT[c]) for c in range(3)) < sum(abs(mean[c] - UNLIT[c]) for c in range(3))
    want_lit = (score // 10 ** k) % 10 == m
    n_lit += is_lit
    if is_lit != want_lit:
        wrong.append("%s %s (ring mean %s)" % (name, "lit" if is_lit else "unlit", [round(v) for v in mean]))
check(not wrong, "exactly the lamps of %d are lit (%d lit; wrong: %s)" % (score, n_lit, wrong or "none"))
out.close()
sys.exit(1 if failed else 0)
PY
geom_file=$out/.lcd_geometry
if python3 -I "$analyse_py" "$out/.score_devices.ppm" "$summary" "$geom_file"; then
  verdict=0
else
  verdict=1
fi
rm -f "$out/.score_devices.ppm"
if [ -s "$geom_file" ]; then
  convert "$out/score_devices.png" -crop "$(cat "$geom_file")" +repage "$out/score_lcd.png"
  note "cropped LCD: $out/score_lcd.png"
fi
rm -f "$geom_file"
[ "$verdict" = 0 ] || fail "frame checks failed (see $summary)"
note "kp259_score_devices.sh: all checks passed; captures in $out"
