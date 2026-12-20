#!/bin/sh
# The pause windowed evidence of #520 KP-223 (PROCESS.md R12): builds the
# grey-box bundle and the release pin_app, runs the app under its own Xvfb
# (1280x720) on lavapipe and captures the X root window (the app's presented
# frames, not a readback):
#   scripts/windowed/kp223_pause.sh <out_dir>
# Run 1 (default pause settings):
#   1. start, wait 3 s: frame_pause_a_running.png
#   2. Esc (the menu opens and pauses: `pause_on_menu` is on by default),
#      wait 2 s: frame_pause_b_menu_paused.png; stderr
#      `pin_app: pause: paused tick=N reasons=menu`
#   3. Esc (the menu closes, the game resumes at once): stderr
#      `pin_app: pause: resumed tick=M paused_ms=T ticks_during_pause=K
#      audio_peak_during_pause=P`; checks K == 0, M == N, P == 0.0,
#      T >= 1500 (the tick counter froze and the audio was silent)
#   4. Left Shift (left flipper) pressed and released at once; from the
#      latency trace, that press's key-to-applying-tick latency is checked
#      against the windowed harness's CI bound (the engine part at most one
#      tick + 2 ms, plus an observed stall; the forwarding part at most
#      10 ms; crates/pin_app/tests/windowed/verdict.rs)
#   then `1` (start) and Space (launch) put a ball in play
#   5. `p` (manual pause): frame_pause_c1_paused_overlay.png and, 1 s later,
#      frame_pause_c2_paused_overlay.png; checks: the PAUSED banner region
#      (centred, 480x110 at 1280x720: 400..880 x 305..415) of c1 differs from
#      a's by a mean luma above PAUSE_LUMA_MIN (0.03 of full scale) and holds
#      the white text (at least 200 pixels of luma >= 0.9); c2 equals c1
#      outside the banner (at most 0.1 % of the pixels differ by more than
#      2 %: the displays and the table hold their last frame)
#   6. `p` again (resume), wait 2 s: frame_pause_e_resumed.png, which must
#      differ from a (the game runs); a further `p`/`p` pause shows the tick
#      counter advanced by at least 1000 ticks after the resume
# Run 2 (`[game] resume_countdown_s = 2`):
#   7. `p`: frame_pause_d_paused.png; `p`: within the countdown
#      frame_pause_d_countdown.png, whose countdown banner region (480x190:
#      400..880 x 265..455) differs from the plain PAUSED capture; the
#      resumed line reports ticks_during_pause=0 and paused_ms >= 2000 + the
#      time between the two presses (the tick counter stays frozen until the
#      countdown ends)
#   8. every capture is <out_dir>/frame_pause_*.png (the workflow's artifact
#      glob target/windowed/frame_*.png uploads them); the measured values
#      and the result go to <out_dir>/pause_summary.txt, which is also
#      appended to $GITHUB_STEP_SUMMARY when that is set.
# The app's stderr, configs and traces stay in <out_dir>/kp223/. Every check
# that fails makes the script exit non-zero; no capture may be one flat
# colour. Keys go through xdotool when it is installed, else through XTest
# from a python3 ctypes helper (libXtst); captures through xwd + convert,
# else ImageMagick import (the helpers follow kp115_backbox.sh).
# Environment: CARGO_TARGET_DIR (default <repo>/target), KP_GREYBOX_BUNDLE
# (default <target>/greybox), LP_NUM_THREADS (default 2).
set -eu
if [ "$#" -ne 1 ]; then
  echo "usage: $0 <out_dir>" >&2
  exit 2
fi
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"
mkdir -p "$1"
out=$(cd "$1" && pwd)
work=$out/kp223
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
app=$target/release/pin_app
summary=$out/pause_summary.txt
rm -f "$summary" "$out"/frame_pause_*.png
for tool in Xvfb convert compare python3; do
  command -v "$tool" >/dev/null 2>&1 || {
    echo "kp223_pause.sh: $tool not found (apt-get install xvfb imagemagick python3)" >&2
    exit 2
  }
done
have_xdotool=0
command -v xdotool >/dev/null 2>&1 && have_xdotool=1
have_xwd=0
command -v xwd >/dev/null 2>&1 && have_xwd=1
if [ "$have_xwd" = 0 ]; then
  command -v import >/dev/null 2>&1 || {
    echo "kp223_pause.sh: neither xwd nor ImageMagick import found" >&2
    exit 2
  }
fi
tables/greybox/build.sh "$bundle"
cargo build --release -p pin_app

export LP_NUM_THREADS="${LP_NUM_THREADS:-2}"
export WGPU_BACKEND=vulkan
export SDL_VIDEODRIVER=x11
export SDL_AUDIO_DRIVER=dummy

# Thresholds (derived in the header comment and documented in
# docs/DEVELOPMENT.md): the banner is a near-black, mostly opaque box with
# white text, so over the grey-box table its region's mean luma changes by
# far more than 0.03; an unchanged frame differs by 0.
PAUSE_LUMA_MIN=0.03
PAUSE_TEXT_PX_MIN=200
PAUSE_HOLD_MAX_FRACTION=0.001
banner_geo=480x110+400+305
countdown_geo=480x190+400+265

xvfb_pid=
app_pid=
cleanup() {
  if [ -n "$app_pid" ]; then kill "$app_pid" 2>/dev/null || :; fi
  if [ -n "$xvfb_pid" ]; then kill "$xvfb_pid" 2>/dev/null || :; fi
  if [ -n "${xtest_py:-}" ]; then rm -f "$xtest_py" || :; fi
}
trap cleanup EXIT INT TERM

fail() {
  echo "kp223_pause.sh: FAIL: $*" >&2
  {
    echo "result: FAIL"
    echo "reason: $*"
  } >>"$summary"
  if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
    {
      echo "### Windowed pause run (KP-223)"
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

# Our own X server: Xvfb picks a free display and reports it on fd 3.
dispfile=$work/.display
rm -f "$dispfile"
Xvfb -displayfd 3 -screen 0 1280x720x24 -nolisten tcp 3>"$dispfile" 2>/dev/null &
xvfb_pid=$!
i=0
while [ ! -s "$dispfile" ]; do
  i=$((i + 1))
  [ "$i" -le 100 ] || { echo "kp223_pause.sh: Xvfb did not start" >&2; exit 1; }
  sleep 0.1
done
DISPLAY=:$(tr -d '\n' <"$dispfile")
export DISPLAY
rm -f "$dispfile"

# The XTest helper used without xdotool: `xtest.py <down|up|tap> <key>`, key
# an X keysym name (Escape, p, Shift_L).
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
code = x11.XKeysymToKeycode(d, x11.XStringToKeysym(key.encode()))
if code == 0:
    sys.exit("unknown key " + key)
xt.XTestFakeMotionEvent(d, -1, 640, 360, 0)
if action in ("down", "tap"):
    xt.XTestFakeKeyEvent(d, code, 1, 0)
    x11.XFlush(d)
if action == "tap":
    time.sleep(0.1)
if action in ("up", "tap"):
    xt.XTestFakeKeyEvent(d, code, 0, 0)
x11.XFlush(d)
x11.XCloseDisplay(d)
PY
# key <down|up|tap> <keysym>: one synthetic key event (xdotool or XTest).
key() {
  if [ "$have_xdotool" = 1 ]; then
    case $1 in
      down) xdotool keydown "$2" ;;
      up) xdotool keyup "$2" ;;
      tap) xdotool key "$2" ;;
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
    0|0.0*) fail "blank capture $1 (grey spread $spread)" ;;
  esac
  echo "captured $1 (grey spread $spread)"
}

# start_app <name> <config>: starts the app and waits for its first
# presented frame (the latency trace's marker line).
start_app() {
  log=$work/app_$1.log
  trace=$work/trace_$1.csv
  : >"$log"
  rm -f "$trace"
  "$app" --table "$bundle" --config "$2" --latency-trace "$trace" \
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
    if [ -n "$win" ]; then xdotool windowactivate "$win" 2>/dev/null || :; fi
  fi
}

# stop_app: SIGTERM (SDL turns it into a quit), so the app shuts down in
# order and commits its latency trace.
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

# wait_lines <pattern> <count>: waits (20 s at most) until the app's log
# holds <count> lines matching <pattern>; prints the last one.
wait_lines() {
  i=0
  while [ "$(grep -c "$1" "$log" || :)" -lt "$2" ]; do
    i=$((i + 1))
    if [ "$i" -gt 200 ] || ! kill -0 "$app_pid" 2>/dev/null; then
      tail -n 20 "$log" >&2
      fail "no line $2 matching '$1' in $log"
    fi
    sleep 0.1
  done
  grep "$1" "$log" | sed -n "$2p"
}

# field <line> <name>: the value of `name=value` in a pause line.
field() {
  printf '%s\n' "$1" | tr ' ' '\n' | sed -n "s/^$2=//p"
}

# region_stats <a> <b> <geometry>: "mean_abs_luma_diff bright_px_in_b" of a
# region (luma 0..1).
region_stats() {
  convert "$1" -crop "$3" +repage -colorspace Gray "$work/.ra.png"
  convert "$2" -crop "$3" +repage -colorspace Gray "$work/.rb.png"
  diff=$(convert "$work/.ra.png" "$work/.rb.png" -compose difference -composite \
    -format '%[fx:mean]' info:)
  bright=$(convert "$work/.rb.png" -threshold 90% -format '%[fx:mean*w*h]' info:)
  rm -f "$work/.ra.png" "$work/.rb.png"
  echo "$diff ${bright%.*}"
}

# diff_outside <a> <b> <geometry>: pixels differing by more than 2 % with
# the region blacked out in both, and the total pixel count.
diff_outside() {
  draw="rectangle $(echo "$3" | awk -F'[x+]' '{print $3","$4" "$3+$1-1","$4+$2-1}')"
  convert "$1" -fill black -draw "$draw" "$work/.oa.png"
  convert "$2" -fill black -draw "$draw" "$work/.ob.png"
  n=$(compare -metric AE -fuzz 2% "$work/.oa.png" "$work/.ob.png" null: 2>&1 | sed 's/[^0-9.].*//')
  total=$(convert "$work/.oa.png" -format '%[fx:w*h]' info:)
  rm -f "$work/.oa.png" "$work/.ob.png"
  echo "${n:-0} $total"
}

# gt <a> <b>: a > b (decimals).
gt() { awk -v a="$1" -v b="$2" 'BEGIN { exit !(a > b) }'; }

: >"$summary"
note "kp223_pause.sh: pause windowed evidence (Xvfb 1280x720, $(basename "$app"))"

# ---------------------------------------------------------------- run 1
cfg1=$work/config_default.toml
printf 'camera_preset = "standard"\n' >"$cfg1"
start_app default "$cfg1"
sleep 3
capture "$out/frame_pause_a_running.png"

# 2-3. The menu pauses (default pause_on_menu = true) and Esc resumes.
key tap Escape
sleep 2
capture "$out/frame_pause_b_menu_paused.png"
paused=$(wait_lines "pin_app: pause: paused" 1)
note "menu pause: $paused"
n=$(field "$paused" tick)
reasons=$(field "$paused" reasons)
[ "$reasons" = menu ] || fail "menu pause reasons=$reasons, expected menu"
key tap Escape
resumed=$(wait_lines "pin_app: pause: resumed" 1)
# 4. The first input after the resume: the left flipper, at once.
key down Shift_L
sleep 0.15
key up Shift_L
note "menu resume: $resumed"
m=$(field "$resumed" tick)
t=$(field "$resumed" paused_ms)
k=$(field "$resumed" ticks_during_pause)
p=$(field "$resumed" audio_peak_during_pause)
[ "$k" = 0 ] || fail "ticks_during_pause=$k during the menu pause (tick counter not frozen)"
[ "$m" = "$n" ] || fail "resumed tick=$m != paused tick=$n"
gt "$p" 0 && fail "audio_peak_during_pause=$p (audio not silent)"
[ "$t" -ge 1500 ] || fail "paused_ms=$t < 1500"
note "check: tick frozen (N=$n M=$m K=$k), audio silent (peak $p), paused ${t} ms: ok"

# A ball in play: start (`1`) and launch (Space).
sleep 0.5
key tap 1
sleep 1
key down space
sleep 1
key up space
sleep 1.5

# 5. Manual pause: the PAUSED banner, the frame held.
key tap p
wait_lines "pin_app: pause: paused" 2 >/dev/null
sleep 0.5
capture "$out/frame_pause_c1_paused_overlay.png"
sleep 1
capture "$out/frame_pause_c2_paused_overlay.png"
stats=$(region_stats "$out/frame_pause_a_running.png" "$out/frame_pause_c1_paused_overlay.png" "$banner_geo")
luma=${stats% *}
text_px=${stats#* }
note "banner region $banner_geo, c1 vs a: mean |luma diff| $luma, bright text pixels $text_px"
gt "$luma" "$PAUSE_LUMA_MIN" || fail "banner region of c1 does not differ from a (mean $luma <= $PAUSE_LUMA_MIN)"
[ "$text_px" -ge "$PAUSE_TEXT_PX_MIN" ] || fail "banner text missing ($text_px bright pixels < $PAUSE_TEXT_PX_MIN)"
stats=$(diff_outside "$out/frame_pause_c1_paused_overlay.png" "$out/frame_pause_c2_paused_overlay.png" "$banner_geo")
held_px=${stats% *}
total_px=${stats#* }
note "c2 vs c1 outside the banner: $held_px of $total_px pixels differ (> 2 %)"
gt "$held_px" "$(awk -v t="$total_px" -v f="$PAUSE_HOLD_MAX_FRACTION" 'BEGIN { print t * f }')" &&
  fail "the paused frame changed outside the banner ($held_px pixels)"

# 6. Resume: the game runs again.
key tap p
resumed2=$(wait_lines "pin_app: pause: resumed" 2)
note "manual resume: $resumed2"
[ "$(field "$resumed2" ticks_during_pause)" = 0 ] || fail "ticks ran during the manual pause"
gt "$(field "$resumed2" audio_peak_during_pause)" 0 && fail "audio during the manual pause"
m2=$(field "$resumed2" tick)
sleep 2
capture "$out/frame_pause_e_resumed.png"
stats=$(diff_outside "$out/frame_pause_a_running.png" "$out/frame_pause_e_resumed.png" 1x1+0+0)
e_px=${stats% *}
[ "$e_px" -gt 0 ] || fail "the resumed game looks exactly like the first capture"
note "e (resumed) vs a: $e_px pixels differ: the game runs"
key tap p
paused3=$(wait_lines "pin_app: pause: paused" 3)
n3=$(field "$paused3" tick)
note "after the resume the tick counter went from $m2 to $n3"
[ $((n3 - m2)) -ge 1000 ] || fail "only $((n3 - m2)) ticks in 2 s after the resume"
key tap p
wait_lines "pin_app: pause: resumed" 3 >/dev/null
sleep 0.5
stop_app

# 4 (checked on the committed trace). The first left-flipper press.
python3 -I - "$work/trace_default.csv" "$summary" <<'PY' || fail "the first press after the resume missed the latency bound"
import sys
path, summary = sys.argv[1], sys.argv[2]
rows = []
with open(path) as f:
    header = None
    for line in f:
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        cols = line.split(",")
        if cols[0] == "event_seq":
            header = cols
            continue
        if header is None or len(cols) != len(header) or not cols[0].isdigit():
            if header is not None and cols[0] == "frame":
                header = None
            continue
        rows.append(dict(zip(header, cols)))
press = next((r for r in rows if r["input"] == "left_flipper" and r["down"] == "1"), None)
if press is None:
    sys.exit("no left_flipper press in " + path)
ts = int(press["sdl_ts_ns"])
end = int(press["apply_tick_end_sdl_ns"])
recv = int(press["received_sdl_ns"])
stall = press["stall"] == "1"
d1, d0 = int(press["drain_sdl_ns"]), int(press["prev_drain_sdl_ns"])
TICK, TOL, FWD = 1_000_000, 2_000_000, 10_000_000
allow = d1 - d0 if stall and d0 <= ts < d1 else 0
engine = max(0, end - max(ts, recv))
fwd = max(0, recv - ts)
ok = end >= ts and engine <= TICK + TOL + allow and fwd <= FWD
line = (f"first press after the resume: apply tick {press['apply_tick']}, "
        f"key-to-tick-end {end - ts} ns (engine part {engine} ns, bound {TICK + TOL + allow} ns; "
        f"forwarding {fwd} ns, cap {FWD} ns): {'ok' if ok else 'FAIL'}")
print(line)
with open(summary, "a") as s:
    s.write(line + "\n")
sys.exit(0 if ok else 1)
PY

# ---------------------------------------------------------------- run 2
cfg2=$work/config_countdown.toml
printf 'camera_preset = "standard"\n\n[game]\nresume_countdown_s = 2\n' >"$cfg2"
start_app countdown "$cfg2"
sleep 3
key tap p
paused=$(wait_lines "pin_app: pause: paused" 1)
sleep 0.5
capture "$out/frame_pause_d_paused.png"
sleep 0.5
key tap p
sleep 0.5
capture "$out/frame_pause_d_countdown.png"
stats=$(region_stats "$out/frame_pause_d_paused.png" "$out/frame_pause_d_countdown.png" "$countdown_geo")
cd_diff=${stats% *}
note "countdown region $countdown_geo, countdown vs paused: mean |luma diff| $cd_diff"
gt "$cd_diff" 0.005 || fail "the countdown capture shows no countdown ($cd_diff)"
resumed=$(wait_lines "pin_app: pause: resumed" 1)
note "countdown resume: $resumed"
[ "$(field "$resumed" ticks_during_pause)" = 0 ] || fail "ticks ran during the countdown"
[ "$(field "$resumed" tick)" = "$(field "$paused" tick)" ] || fail "tick moved during the countdown"
cms=$(field "$resumed" paused_ms)
[ "$cms" -ge 2900 ] || fail "paused_ms=$cms: the countdown ended early (expected >= 2900)"
gt "$(field "$resumed" audio_peak_during_pause)" 0 && fail "audio during the countdown"
note "check: frozen through the 2 s countdown (paused ${cms} ms): ok"
stop_app

echo "result: PASS" >>"$summary"
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  {
    echo "### Windowed pause run (KP-223)"
    echo '```'
    cat "$summary"
    echo '```'
  } >>"$GITHUB_STEP_SUMMARY" || :
fi
echo "kp223_pause.sh: all checks passed; captures in $out/frame_pause_*.png"
