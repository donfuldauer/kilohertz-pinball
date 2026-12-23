#!/bin/sh
# The frame pacing windowed evidence of #535 KP-238 (PROCESS.md R12): builds
# the grey-box bundle and the release pin_app, runs the app under its own
# Xvfb on lavapipe and checks what a player sees and what the pacing does:
#   scripts/windowed/kp238_pacing.sh <out_dir>
# (a) The FPS counter (debug view, no --table, Xvfb 480x360): the X root is
#     captured with `[display_pacing] show_fps = false` and `= true`
#     (frame_pacing_counter_off.png / frame_pacing_counter_on.png); the
#     counter rectangle (top-right, COUNTER_GEO) of "on" differs from "off"
#     by a mean luma above COUNTER_LUMA_MIN (0.03 of full scale) and holds at
#     least COUNTER_TEXT_PX_MIN (100) pixels of luma >= 0.9. The FPS counter
#     key (`f`, a synthetic key event) hides it (fewer than 100 bright
#     pixels, a mean luma difference from "off" of at most 0.01) and shows
#     it again. A second run (Xvfb 1280x720, `vsync = "off"` with
#     `vrr = true`) walks the open menu to its Frame pacing tab with Return
#     (Launch: Select on the tab bar) (frame_pacing_menu_tab.png, the
#     fallback reason beside the VSync row; the tab's region, 120x26 at
#     562,81, must differ from the Tables-panel capture by a mean luma above
#     0.05: it is now the highlighted tab); its log must hold the reason
#     once (`pin_app: pacing: VSync Off ignores variable refresh rate; using
#     <mode>`).
# (b) The frame-rate limit (debug view, no --table, `vsync = "off"` so the
#     limiter alone paces the playfield, Xvfb 480x360): the app's pacing line
#     (`pin_app: pacing: present_mode=.. frame_latency=.. limit_hz=..
#     presented=.. window_ms=.. fps=..`, printed after the shutdown line) is
#     read for no limit (the unlimited rate U) and for each limit L of 30, 60
#     and 120; the precondition is U >= 1.25 L. With it, |fps - L| <= 2 % of
#     L; without it, 30 and 60 fail and 120 is reported "untestable here:
#     measured unlimited rate U fps" (the limiter's simulated-clock tests
#     are the evidence then). Every pacing line must show frame_latency=1.
# (c) The simulation's real-time rate with the grey-box table (Xvfb
#     1280x720) under each limit 30, 60 and 120: from the shutdown line
#     (`pin_app: N sim ticks (D dropped), ...`) N / (N + D) >= 0.999; the
#     software-adapter warning appears exactly once per run.
# (d) The existing flipper-latency harness (scripts/windowed/run.sh, 60 s)
#     with `[display_pacing] vsync = "on"` written explicitly into the
#     config.toml the app reads (SDL's per-user data directory under a
#     private XDG_DATA_HOME); its summary (each check and the measured
#     numbers) is copied into the summary here. Output in <out_dir>/kp238/latency.
# (e) The Independent Tester's ignored windowed tests, when the file exists:
#     cargo test --release -p pin_app --test spec_pacing_windowed -- --ignored
#     --test-threads=1 (PIN_APP_BIN, KP_GREYBOX_BUNDLE and DISPLAY set).
# Every capture is <out_dir>/frame_pacing_*.png (the workflow's artifact glob
# target/windowed/frame_*.png uploads them); the measured values and the
# result go to <out_dir>/pacing_summary.txt, also appended to
# $GITHUB_STEP_SUMMARY when set. Logs and configs stay in <out_dir>/kp238/.
# Any failed check exits non-zero.
# Environment: CARGO_TARGET_DIR (default <repo>/target), KP_GREYBOX_BUNDLE
# (default <target>/greybox), LP_NUM_THREADS (default 2), KP238_RUN_MS
# (default 7000: each debug-view run), KP238_TABLE_RUN_MS (default 30000:
# each grey-box run of (c), long enough that the table's start-up, when
# lavapipe compiles its pipelines on every core, cannot dominate the ratio;
# the 60 s latency harness measures the same ratio over 60 s).
set -eu
if [ "$#" -ne 1 ]; then
  echo "usage: $0 <out_dir>" >&2
  exit 2
fi
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"
mkdir -p "$1"
out=$(cd "$1" && pwd)
work=$out/kp238
rm -rf "$work"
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
run_ms=${KP238_RUN_MS:-7000}
table_run_ms=${KP238_TABLE_RUN_MS:-30000}
summary=$out/pacing_summary.txt
rm -f "$summary" "$out"/frame_pacing_*.png
for tool in Xvfb xdotool convert compare python3; do
  command -v "$tool" >/dev/null 2>&1 || {
    echo "kp238_pacing.sh: $tool not found (apt-get install xvfb xdotool imagemagick python3)" >&2
    exit 2
  }
done
have_xwd=0
command -v xwd >/dev/null 2>&1 && have_xwd=1
if [ "$have_xwd" = 0 ]; then
  command -v import >/dev/null 2>&1 || {
    echo "kp238_pacing.sh: neither xwd nor ImageMagick import found" >&2
    exit 2
  }
fi
tables/greybox/build.sh "$bundle"
cargo build --release -p pin_app

export LP_NUM_THREADS="${LP_NUM_THREADS:-2}"
export WGPU_BACKEND=vulkan
export SDL_VIDEODRIVER=x11
export SDL_AUDIO_DRIVER=dummy

# Thresholds (docs/DEVELOPMENT.md "Pacing run").
COUNTER_LUMA_MIN=0.03
COUNTER_TEXT_PX_MIN=100
COUNTER_HIDDEN_LUMA_MAX=0.01
FPS_TOLERANCE=0.02
PRECONDITION=1.25
REALTIME_MIN=0.999
small_w=480
small_h=360
# The counter rectangle: 6 px from the top and right edges, one line of
# 13 px monospace text (at most about 240 x 34 px with its margins).
COUNTER_GEO=250x36+$((small_w - 252))+2

xvfb_pid=
app_pid=
cleanup() {
  if [ -n "$app_pid" ]; then kill "$app_pid" 2>/dev/null || :; fi
  if [ -n "$xvfb_pid" ]; then kill "$xvfb_pid" 2>/dev/null || :; fi
}
trap cleanup EXIT INT TERM

publish() {
  if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
    {
      echo "### Windowed pacing run (KP-238)"
      echo '```'
      cat "$summary"
      echo '```'
    } >>"$GITHUB_STEP_SUMMARY" || :
  fi
}

fail() {
  echo "kp238_pacing.sh: FAIL: $*" >&2
  {
    echo "result: FAIL"
    echo "reason: $*"
  } >>"$summary"
  publish
  exit 1
}

note() {
  echo "$*"
  echo "$*" >>"$summary"
}

# xvfb <WxH>: (re)starts our own X server at that size; sets DISPLAY.
xvfb() {
  if [ -n "$xvfb_pid" ]; then
    kill "$xvfb_pid" 2>/dev/null || :
    wait "$xvfb_pid" 2>/dev/null || :
    xvfb_pid=
  fi
  dispfile=$work/.display
  rm -f "$dispfile"
  Xvfb -displayfd 3 -screen 0 "${1}x24" -nolisten tcp 3>"$dispfile" 2>/dev/null &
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

KP_WINDOWED_DIR="$root/scripts/windowed"
# key <down|up|tap> <key>: the shared XTest sender (xtest_keys.sh).
# shellcheck source=/dev/null  # sibling xtest_keys.sh, found via KP_WINDOWED_DIR at run time
. "$KP_WINDOWED_DIR/xtest_keys.sh"

# start_app <name> <config> [--table]: starts the app (a bounded run of
# $run_ms ms) and waits for its first presented frame.
start_app() {
  log=$work/app_$1.log
  : >"$log"
  if [ "${3:-}" = "--table" ]; then
    "$app" --table "$bundle" --config "$2" --latency-trace "$work/trace_$1.csv" \
      --run-ms "$run_ms" 2>"$log" >/dev/null &
  else
    "$app" --config "$2" --latency-trace "$work/trace_$1.csv" \
      --run-ms "$run_ms" 2>"$log" >/dev/null &
  fi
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
  win=$(xdotool search --sync --onlyvisible --pid "$app_pid" 2>/dev/null | head -n 1 || :)
  if [ -n "$win" ]; then xdotool windowactivate "$win" 2>/dev/null || :; fi
}

# close_browser: the run without --table opens the menu on its Tables panel;
# Esc closes it so the debug view is drawn alone.
close_browser() {
  sleep 0.3
  key tap Escape
}

# wait_app: waits for the bounded run to end (twice its length at most).
wait_app() {
  i=0
  while kill -0 "$app_pid" 2>/dev/null; do
    i=$((i + 1))
    if [ "$i" -gt $((run_ms / 50 + 600)) ]; then
      kill -KILL "$app_pid" 2>/dev/null || :
      fail "the app did not end its $run_ms ms run ($log)"
    fi
    sleep 0.1
  done
  wait "$app_pid" 2>/dev/null || :
  app_pid=
}

# field <line> <name>: the value of `name=value` in a line.
field() {
  printf '%s\n' "$1" | tr ' ' '\n' | sed -n "s/^$2=//p"
}

# pacing_line: the pacing line of the current log.
pacing_line() {
  line=$(grep "^pin_app: pacing: present_mode=" "$log" | tail -n 1 || :)
  [ -n "$line" ] || fail "no pacing line in $log"
  printf '%s\n' "$line"
}

# region_stats <a> <b> <geometry>: "mean_abs_luma_diff bright_px_in_b".
region_stats() {
  convert "$1" -crop "$3" +repage -colorspace Gray "$work/.ra.png"
  convert "$2" -crop "$3" +repage -colorspace Gray "$work/.rb.png"
  diff=$(convert "$work/.ra.png" "$work/.rb.png" -compose difference -composite \
    -format '%[fx:mean]' info:)
  bright=$(convert "$work/.rb.png" -threshold 90% -format '%[fx:mean*w*h]' info:)
  rm -f "$work/.ra.png" "$work/.rb.png"
  echo "$diff ${bright%.*}"
}

gt() { awk -v a="$1" -v b="$2" 'BEGIN { exit !(a > b) }'; }
ge() { awk -v a="$1" -v b="$2" 'BEGIN { exit !(a >= b) }'; }

mkdir -p "$work/no_tables"
: >"$summary"
note "kp238_pacing.sh: frame pacing windowed evidence ($(basename "$app"), lavapipe)"

# ------------------------------------------------- (a) the FPS counter
xvfb "${small_w}x${small_h}"
cfg_off=$work/config_counter_off.toml
printf 'tables_dir = "%s"\n\n[display_pacing]\nvsync = "off"\nvrr = true\nshow_fps = false\n' \
  "$work/no_tables" >"$cfg_off"
cfg_on=$work/config_counter_on.toml
printf 'tables_dir = "%s"\n\n[display_pacing]\nvsync = "off"\nvrr = true\nshow_fps = true\n' \
  "$work/no_tables" >"$cfg_on"
start_app counter_off "$cfg_off"
close_browser
sleep 1.5
capture "$out/frame_pacing_counter_off.png"
wait_app
start_app counter_on "$cfg_on"
close_browser
sleep 1.5
capture "$out/frame_pacing_counter_on.png"
stats=$(region_stats "$out/frame_pacing_counter_off.png" "$out/frame_pacing_counter_on.png" "$COUNTER_GEO")
luma=${stats% *}
text_px=${stats#* }
note "counter region $COUNTER_GEO, on vs off: mean |luma diff| $luma, bright text pixels $text_px"
gt "$luma" "$COUNTER_LUMA_MIN" || fail "the counter region does not differ (mean $luma <= $COUNTER_LUMA_MIN)"
[ "$text_px" -ge "$COUNTER_TEXT_PX_MIN" ] || fail "counter text missing ($text_px bright pixels < $COUNTER_TEXT_PX_MIN)"
# The key hides it and shows it again (session only).
key tap f
sleep 0.6
capture "$work/frame_counter_key_hidden.png"
stats=$(region_stats "$out/frame_pacing_counter_off.png" "$work/frame_counter_key_hidden.png" "$COUNTER_GEO")
hid_luma=${stats% *}
hid_px=${stats#* }
note "after the FPS key: mean |luma diff| from off $hid_luma, bright pixels $hid_px"
[ "$hid_px" -lt "$COUNTER_TEXT_PX_MIN" ] || fail "the FPS key did not hide the counter ($hid_px bright pixels)"
gt "$hid_luma" "$COUNTER_HIDDEN_LUMA_MAX" && fail "the hidden counter region still differs ($hid_luma)"
key tap f
sleep 0.6
capture "$work/frame_counter_key_shown.png"
stats=$(region_stats "$out/frame_pacing_counter_off.png" "$work/frame_counter_key_shown.png" "$COUNTER_GEO")
[ "${stats#* }" -ge "$COUNTER_TEXT_PX_MIN" ] || fail "the FPS key did not show the counter again (${stats#* })"
note "check: the FPS key hides and shows the counter: ok"
wait_app
# The menu's Frame pacing tab at 1280x720. The run without --table opens
# the menu on its Tables panel with the tab bar focused; the menu is driven
# by the cabinet inputs, and Launch (Return) is Select, which on the tab bar
# steps to the next tab: four presses reach the fifth tab (its tab
# highlighted), whose VSync row shows the fallback reason beside it.
xvfb 1280x720
start_app menu_tab "$cfg_on"
sleep 0.5
capture "$work/frame_menu_tables.png"
for _ in 1 2 3 4; do
  key tap Return
  sleep 0.25
done
sleep 0.8
capture "$out/frame_pacing_menu_tab.png"
# The "Frame pacing" tab (120x26 at 562,81 in the 1280x720 menu) is now
# the highlighted one: its region differs from the Tables-panel capture.
stats=$(region_stats "$work/frame_menu_tables.png" "$out/frame_pacing_menu_tab.png" 120x26+562+81)
note "Frame pacing tab region (120x26+562+81) vs the Tables panel: mean |luma diff| ${stats% *}"
gt "${stats% *}" 0.05 || fail "the menu did not switch to the Frame pacing tab"
wait_app
grep -q "pin_app: pacing: VSync Off ignores variable refresh rate" "$log" ||
  fail "no fallback reason printed for vrr with VSync Off ($log)"
note "check: the fallback reason is printed: $(grep 'pin_app: pacing: VSync' "$log" | head -n 1)"
[ "$(grep -c 'pin_app: pacing: VSync' "$log")" = 1 ] || fail "the fallback reason was printed more than once"

# ------------------------------------------- (b) the frame-rate limit
xvfb "${small_w}x${small_h}"
# measure <name> <limit>: one debug-view run; checks the pacing line's
# frame latency and limit and prints its fps.
measure() {
  cfg=$work/config_limit_$1.toml
  printf 'tables_dir = "%s"\n\n[display_pacing]\nvsync = "off"\nframe_limit_hz = %s\n' \
    "$work/no_tables" "$2" >"$cfg"
  start_app "limit_$1" "$cfg"
  close_browser
  wait_app
  line=$(pacing_line)
  echo "$line" >>"$summary"
  [ "$(field "$line" frame_latency)" = 1 ] || fail "frame_latency is not 1: $line"
  want=$2
  [ "$want" = 0 ] && want=off
  [ "$(field "$line" limit_hz)" = "$want" ] || fail "the pacing line's limit_hz is not $want: $line"
  field "$line" fps
}
unlimited=$(measure off 0)
note "unlimited rate (vsync off, no limit): $unlimited fps"
for limit in 30 60 120; do
  if ! ge "$unlimited" "$(awk -v l="$limit" -v p="$PRECONDITION" 'BEGIN { print l * p }')"; then
    if [ "$limit" = 120 ]; then
      note "limit 120: untestable here: measured unlimited rate $unlimited fps (< $PRECONDITION x 120); the limiter's simulated-clock tests are the evidence"
      continue
    fi
    fail "precondition: unlimited rate $unlimited fps < $PRECONDITION x $limit"
  fi
  fps=$(measure "$limit" "$limit")
  err=$(awk -v f="$fps" -v l="$limit" 'BEGIN { d = f - l; if (d < 0) d = -d; print d / l }')
  note "limit $limit: $fps fps (error $err of the limit)"
  gt "$err" "$FPS_TOLERANCE" && fail "limit $limit: $fps fps is not within 2 %"
done

# --------------------------------- (c) the simulation's real-time rate
xvfb 1280x720
for limit in 30 60 120; do
  cfg=$work/config_table_$limit.toml
  printf 'camera_preset = "standard"\n\n[display_pacing]\nframe_limit_hz = %s\n' "$limit" >"$cfg"
  saved_run_ms=$run_ms
  run_ms=$table_run_ms
  start_app "table_$limit" "$cfg" --table
  wait_app
  run_ms=$saved_run_ms
  shutdown=$(grep "sim ticks (" "$log" | tail -n 1 || :)
  [ -n "$shutdown" ] || fail "no shutdown line in $log"
  ticks=$(printf '%s\n' "$shutdown" | sed -n 's/^pin_app: \([0-9]*\) sim ticks (\([0-9]*\) dropped).*/\1/p')
  dropped=$(printf '%s\n' "$shutdown" | sed -n 's/^pin_app: \([0-9]*\) sim ticks (\([0-9]*\) dropped).*/\2/p')
  [ -n "$ticks" ] && [ -n "$dropped" ] || fail "unreadable shutdown line: $shutdown"
  ratio=$(awk -v n="$ticks" -v d="$dropped" 'BEGIN { printf "%.5f", n / (n + d) }')
  line=$(pacing_line)
  note "grey-box table, limit $limit: $ticks ticks, $dropped dropped, real-time ratio $ratio; $line"
  ge "$ratio" "$REALTIME_MIN" || fail "limit $limit: real-time ratio $ratio < $REALTIME_MIN"
  [ "$(field "$line" frame_latency)" = 1 ] || fail "frame_latency is not 1: $line"
  warns=$(grep -c "software graphics adapter" "$log" || :)
  note "limit $limit: software-adapter warnings: $warns"
  [ "$warns" -le 1 ] || fail "the software-adapter warning was printed $warns times"
done
kill "$xvfb_pid" 2>/dev/null || :
wait "$xvfb_pid" 2>/dev/null || :
xvfb_pid=
unset DISPLAY

# -------------------- (d) the flipper-latency harness with VSync On
xdg=$work/xdg
mkdir -p "$xdg/kilohertz/pinball"
printf '[display_pacing]\nvsync = "on"\n' >"$xdg/kilohertz/pinball/config.toml"
lat_out=$work/latency
status=0
XDG_DATA_HOME=$xdg scripts/windowed/run.sh "$lat_out" || status=$?
if [ -f "$lat_out/summary.txt" ]; then
  note "flipper-latency harness with [display_pacing] vsync = \"on\" ($lat_out/summary.txt):"
  sed 's/^/  /' "$lat_out/summary.txt" | tee -a "$summary"
fi
grep -q 'vsync = "on"' "$xdg/kilohertz/pinball/config.toml" || fail "the harness config lost vsync = \"on\""
if [ -f "$lat_out/pin_app_stderr.log" ]; then
  pl=$(grep "^pin_app: pacing: present_mode=" "$lat_out/pin_app_stderr.log" | tail -n 1 || :)
  note "harness pacing line: ${pl:-none}"
fi
[ "$status" = 0 ] || fail "the flipper-latency harness failed with VSync On (exit $status)"
note "check: the flipper-latency harness passes with VSync On: ok"

# ------------------------- (e) the Independent Tester's windowed tests
if [ -f crates/pin_app/tests/spec_pacing_windowed.rs ]; then
  xvfb 1280x720
  status=0
  PIN_APP_BIN=$app KP_GREYBOX_BUNDLE=$bundle \
    cargo test --release -p pin_app --test spec_pacing_windowed -- --ignored --test-threads=1 \
    >"$work/spec_pacing_windowed.log" 2>&1 || status=$?
  tail -n 5 "$work/spec_pacing_windowed.log" | sed 's/^/  /' | tee -a "$summary"
  [ "$status" = 0 ] || fail "spec_pacing_windowed failed (exit $status, $work/spec_pacing_windowed.log)"
  note "check: spec_pacing_windowed: ok"
else
  note "spec_pacing_windowed.rs not present: skipped"
fi

echo "result: PASS" >>"$summary"
publish
echo "kp238_pacing.sh: all checks passed; captures in $out/frame_pacing_*.png"
