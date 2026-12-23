#!/bin/sh
# The Independent Tester's windowed evidence of #539 KP-242 (PROCESS.md R12):
# three dedicated windows with rotated and mirrored roles, in the real
# pin_app on lavapipe under its own Xvfb (1920x1080, black root):
#   scripts/windowed/kp242_spec_cabinet.sh <out_dir>
# Mocked displays (PIN_MOCK_DISPLAYS, no physical sizes):
#   0 playfield  1080x1080+0+0
#   1 backglass   640x480+1080+0
#   2 score       480x120+1080+480
# Runs (each a fresh app on the grey-box bundle, captured after settling
# at the first fully lit attract title with the start prompt visible):
#   A1, A2  scripts/windowed/fixtures/kp242_spec/config_a.toml: cabinet mode,
#           every [cabinet] key at its default
#   B       scripts/windowed/fixtures/kp242_spec/config_b.toml: playfield
#           rotation 90, backglass rotation 180, score mirrored
# Analytic checks, in this order (the script exits 1 when one fails):
#   (a) each run: every mocked rectangle holds non-uniform content and every
#       pixel outside the three rectangles is the Xvfb background (black)
#   noise floor: per rectangle, the mean absolute channel difference (0..255)
#       of A1 against A2; tolerance = 3 x floor + KP242_TOL_CONST (default 2)
#   (b) B's backglass rotated 180 degrees equals A1's within the tolerance
#   (c) B's score flipped horizontally equals A1's within the tolerance
#   (d) B's playfield is A1's turned a quarter turn clockwise: the bounding
#       box of the lit playfield (luma above the rectangle's background
#       level) is tall in A1 and wide in B with w_B/h_B = h_A/w_A within
#       10 %; the centre of mass of the bright pixels moves to A1's centre of
#       mass turned 90 degrees clockwise about the window centre (within 4 %
#       of the window side) and B turned back (counter-clockwise) is closer
#       to A1 than B as captured
#   (e) negative control: A1's backglass is not its own 180-degree turn, its
#       score not its own mirror image and its playfield not its own quarter
#       turn (each difference above the tolerance), so (b) to (d) can fail
# Outputs (never committed): <out_dir>/A1.png, A2.png, B.png (root
# captures), <out_dir>/<run>_<role>.png (crops), <out_dir>/summary.txt (the
# numbers and the verdict), <out_dir>/app_<run>.log (stderr) and, if any,
# <out_dir>/<run>.rejected.png (last frame waiting for the score).
# Missing Xvfb, ImageMagick import/convert or python3 is exit 2. No xwd or
# xdotool is used.
# Environment: CARGO_TARGET_DIR (default <repo>/target), KP_GREYBOX_BUNDLE
# (default <target>/greybox), KP242_PROFILE (release, the default, or dev),
# KP242_REBUILD=1 (rebuild pin_app even when the binary is present),
# KP242_SETTLE_S (seconds after the first frame before polling the score,
# default 6), KP242_TOL_CONST (default 2), LP_NUM_THREADS (default 2).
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
case $bundle in
  /*) ;;
  *) bundle=$root/$bundle ;;
esac
profile=${KP242_PROFILE:-release}
case $profile in
  release) app=$target/release/pin_app profile_flag=--release ;;
  dev) app=$target/debug/pin_app profile_flag= ;;
  *) echo "kp242_spec_cabinet.sh: KP242_PROFILE must be release or dev" >&2; exit 2 ;;
esac
settle=${KP242_SETTLE_S:-6}
tol_const=${KP242_TOL_CONST:-2}
fixtures=$root/scripts/windowed/fixtures/kp242_spec
summary=$out/summary.txt
for tool in Xvfb import convert python3; do
  command -v "$tool" >/dev/null 2>&1 || {
    echo "kp242_spec_cabinet.sh: $tool not found (apt-get install xvfb imagemagick python3)" >&2
    exit 2
  }
done
: >"$summary"
note() {
  echo "$1"
  echo "$1" >>"$summary"
}
fail() {
  echo "kp242_spec_cabinet.sh: FAIL: $1" >&2
  echo "FAIL: $1" >>"$summary"
  echo "verdict: FAIL" >>"$summary"
  exit 1
}

if [ ! -f "$bundle/table.toml" ]; then
  tables/greybox/build.sh "$bundle"
fi
if [ ! -x "$app" ] || [ "${KP242_REBUILD:-0}" = 1 ]; then
  # shellcheck disable=SC2086 # profile_flag is empty or one word
  cargo build $profile_flag -p pin_app
fi
[ -x "$app" ] || fail "no pin_app binary at $app"
note "app: $app ($profile)"
note "bundle: $bundle"

export LP_NUM_THREADS="${LP_NUM_THREADS:-2}"
export WGPU_BACKEND=vulkan
export PIN_FORCE_FALLBACK_ADAPTER=1
export SDL_VIDEODRIVER=x11
export SDL_AUDIO_DRIVER=dummy
export PIN_MOCK_DISPLAYS="1080x1080+0+0,640x480+1080+0,480x120+1080+480"
note "PIN_MOCK_DISPLAYS=$PIN_MOCK_DISPLAYS"

xvfb_pid=
app_pid=
analyse_py=
cleanup() {
  [ -n "$app_pid" ] && kill "$app_pid" 2>/dev/null || :
  [ -n "$xvfb_pid" ] && kill "$xvfb_pid" 2>/dev/null || :
  [ -n "$analyse_py" ] && rm -f "$analyse_py" || :
}
trap cleanup EXIT INT TERM

# Our own X server (black root, -br): Xvfb picks a free display and reports
# it on fd 3.
dispfile=$out/.display
rm -f "$dispfile"
Xvfb -displayfd 3 -screen 0 1920x1080x24 -br -nolisten tcp 3>"$dispfile" 2>/dev/null &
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

# The first playfield present does not synchronize the score animation.
# Test each fresh root independently and keep the original PNG bytes.
capture_ready() {
  python3 -I - "$app_pid" "$out" "$1" "$summary" <<'PY'
import os
from pathlib import Path
import subprocess
import sys
import time

pid, out, run, summary = sys.argv[1:]
root = Path(out) / (run + ".png")
rejected = root.with_suffix(".rejected.png")
deadline = time.monotonic() + 24  # Six 4 s attract cycles at normal speed.


def note(msg):
    line = f"run {run}: {msg}"
    print(line, flush=True)
    with open(summary, "a") as log:
        print(line, file=log)


def remaining():
    seconds = deadline - time.monotonic()
    if seconds <= 0:
        raise TimeoutError("score readiness timed out")
    return seconds


def check_app():
    try:
        os.kill(int(pid), 0)
    except ProcessLookupError:
        raise RuntimeError("app ended during score capture")


def capture():
    root.unlink(missing_ok=True)
    rejected.unlink(missing_ok=True)
    for attempt in range(1, 101):
        check_app()
        frame = subprocess.check_output(["import", "-window", "root", "-define", "png:compression-level=1", "png:-"], timeout=remaining())
        check_app()
        if not frame:
            raise RuntimeError("empty root capture")
        # Check the original size before cropping just the score for readiness.
        data = subprocess.check_output(
            ["convert", "png:-", "-format", "%wx%h\n", "-write", "info:-",
             "-crop", "480x120+1080+480", "+repage", "-depth", "8", "rgb:-"],
            input=frame, timeout=remaining())
        size, _, score = data.partition(b"\n")
        if size != b"1920x1080" or len(score) != 480 * 120 * 3:
            raise RuntimeError(f"invalid root size {size!r} or score length {len(score)}")
        # At full drive the orange DMD's red channel saturates. Use whole
        # rows so neither horizontal orientation is preferred. The title
        # fades in over 400 ms and the prompt blinks every 500 ms.
        red = score[::3]
        title = sum(r >= 254 for r in red[:480 * 60])
        prompt = sum(r >= 254 for r in red[-480 * 30:])
        note(f"attempt {attempt}: lit pixels title={title} prompt={prompt}")
        check_app()
        remaining()
        if title >= 32 and prompt >= 32:
            root.write_bytes(frame)
            return
        rejected.write_bytes(frame)
        # Vary the interval to avoid locking onto the blink period.
        if attempt < 100:
            time.sleep(min(remaining(), (0.13, 0.19, 0.23)[attempt % 3]))
    raise RuntimeError("score not ready after 100 attempts")


try:
    capture()
except (OSError, RuntimeError, subprocess.SubprocessError) as error:
    note(f"score capture failed: {error}")
    sys.exit(1)
PY
}

# run <name> <config>: a fresh app, settled for $settle s after its first
# presented frame, captured at the ready score phase, then stopped.
run() {
  log=$out/app_$1.log
  : >"$log"
  cfg=$out/config_$1.toml
  cp "$2" "$cfg"
  # --latency-trace makes the app log "first frame presented".
  "$app" --table "$bundle" --config "$cfg" --latency-trace "$out/trace_$1.csv" \
    --run-ms 600000 2>"$log" >/dev/null &
  app_pid=$!
  i=0
  until grep -q "first frame presented" "$log"; do
    i=$((i + 1))
    if [ "$i" -gt 1200 ] || ! kill -0 "$app_pid" 2>/dev/null; then
      tail -n 20 "$log" >&2
      fail "run $1: the app did not present a frame ($log)"
    fi
    sleep 0.1
  done
  sleep "$settle"
  kill -0 "$app_pid" 2>/dev/null || fail "run $1: the app ended before the capture"
  capture_ready "$1" || fail "run $1: could not capture the ready score"
  kill -0 "$app_pid" 2>/dev/null || fail "run $1: the app ended during the capture"
  kill "$app_pid" 2>/dev/null || :
  wait "$app_pid" 2>/dev/null || :
  app_pid=
  note "run $1: captured $out/$1.png"
}

run A1 "$fixtures/config_a.toml"
run A2 "$fixtures/config_a.toml"
run B "$fixtures/config_b.toml"

for r in A1 A2 B; do
  convert "$out/$r.png" -depth 8 "ppm:$out/.$r.ppm"
done
for r in A1 B; do
  convert "$out/$r.png" -crop 1080x1080+0+0 +repage "$out/${r}_playfield.png"
  convert "$out/$r.png" -crop 640x480+1080+0 +repage "$out/${r}_backglass.png"
  convert "$out/$r.png" -crop 480x120+1080+480 +repage "$out/${r}_score.png"
done

analyse_py=$(mktemp)
cat >"$analyse_py" <<'PY'
import sys

out_dir, summary, tol_const = sys.argv[1], sys.argv[2], float(sys.argv[3])
log = open(summary, "a")
failed = []


def say(msg):
    print(msg)
    log.write(msg + "\n")


def check(ok, msg):
    say(("ok: " if ok else "FAIL: ") + msg)
    if not ok:
        failed.append(msg)


def read_ppm(path):
    data = open(path, "rb").read()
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
    return w, h, data[pos:pos + w * h * 3]


RECTS = {
    "playfield": (0, 0, 1080, 1080),
    "backglass": (1080, 0, 640, 480),
    "score": (1080, 480, 480, 120),
}


class Img:
    def __init__(self, w, h, px):
        self.w, self.h, self.px = w, h, px

    def get(self, x, y):
        i = (y * self.w + x) * 3
        return self.px[i], self.px[i + 1], self.px[i + 2]


def crop(img, rect):
    x0, y0, w, h = rect
    rows = []
    for y in range(y0, y0 + h):
        i = (y * img.w + x0) * 3
        rows.append(img.px[i:i + w * 3])
    return Img(w, h, b"".join(rows))


def rot180(c):
    px = bytearray(len(c.px))
    n = c.w * c.h
    for k in range(n):
        j = n - 1 - k
        px[3 * j:3 * j + 3] = c.px[3 * k:3 * k + 3]
    return Img(c.w, c.h, bytes(px))


def flop(c):
    rows = []
    for y in range(c.h):
        row = c.px[y * c.w * 3:(y + 1) * c.w * 3]
        rows.append(b"".join(row[3 * x:3 * x + 3] for x in range(c.w - 1, -1, -1)))
    return Img(c.w, c.h, b"".join(rows))


def rot90cw(c):
    # Output (W', H') = (h, w); out(x', y') = in(y', h - 1 - x').
    w2, h2 = c.h, c.w
    px = bytearray(w2 * h2 * 3)
    for y2 in range(h2):
        for x2 in range(w2):
            sx, sy = y2, c.h - 1 - x2
            i = (sy * c.w + sx) * 3
            o = (y2 * w2 + x2) * 3
            px[o:o + 3] = c.px[i:i + 3]
    return Img(w2, h2, bytes(px))


def rot90ccw(c):
    return rot180(rot90cw(c))


def mad(a, b):
    assert (a.w, a.h) == (b.w, b.h)
    return sum(abs(p - q) for p, q in zip(a.px, b.px)) / len(a.px)


def luma(p):
    return 0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]


def spread(c):
    ls = [luma(c.get(x, y)) for y in range(0, c.h, 2) for x in range(0, c.w, 2)]
    return max(ls) - min(ls)


imgs = {}
for r in ("A1", "A2", "B"):
    w, h, px = read_ppm("%s/.%s.ppm" % (out_dir, r))
    check((w, h) == (1920, 1080), "%s capture is 1920x1080 (%dx%d)" % (r, w, h))
    imgs[r] = Img(w, h, px)
if failed:
    sys.exit(1)

# (a) windows at the mocked rectangles.
say("(a) windows at the mocked rectangles")


def inside(x, y):
    for (x0, y0, w, h) in RECTS.values():
        if x0 <= x < x0 + w and y0 <= y < y0 + h:
            return True
    return False


for r, img in imgs.items():
    outside, nonblack = 0, 0
    for y in range(img.h):
        for x in range(1080, img.w):
            if inside(x, y):
                continue
            outside += 1
            if img.get(x, y) != (0, 0, 0):
                nonblack += 1
    check(nonblack == 0, "%s: %d of %d pixels outside the rectangles are not the black background"
          % (r, nonblack, outside))
    for role, rect in RECTS.items():
        s = spread(crop(img, rect))
        check(s >= 20, "%s: %s rectangle holds non-uniform content (luma spread %.1f)" % (r, role, s))
        # The rectangle is the window: its edge rows/columns are not the
        # background everywhere (a smaller window would leave a black frame).
        c = crop(img, rect)
        edges = []
        for name, pts in (
            ("top", [(x, 0) for x in range(c.w)]),
            ("bottom", [(x, c.h - 1) for x in range(c.w)]),
            ("left", [(0, y) for y in range(c.h)]),
            ("right", [(c.w - 1, y) for y in range(c.h)]),
        ):
            lit = sum(1 for (x, y) in pts if c.get(x, y) != (0, 0, 0))
            edges.append("%s %d/%d" % (name, lit, len(pts)))
        say("   %s %s edge pixels not background: %s" % (r, role, ", ".join(edges)))

crops = {r: {role: crop(img, rect) for role, rect in RECTS.items()} for r, img in imgs.items()}

# Noise floor and tolerance.
tol = {}
for role in RECTS:
    floor = mad(crops["A1"][role], crops["A2"][role])
    tol[role] = 3.0 * floor + tol_const
    say("noise floor %s: A1 vs A2 %.3f -> tolerance %.3f" % (role, floor, tol[role]))

# (b) backglass rotated 180.
bg_b = mad(rot180(crops["B"]["backglass"]), crops["A1"]["backglass"])
bg_raw = mad(crops["B"]["backglass"], crops["A1"]["backglass"])
check(bg_b <= tol["backglass"],
      "(b) B backglass turned 180 vs A1: %.3f <= %.3f (as captured %.3f)" % (bg_b, tol["backglass"], bg_raw))

# (c) score mirrored.
sc_b = mad(flop(crops["B"]["score"]), crops["A1"]["score"])
sc_raw = mad(crops["B"]["score"], crops["A1"]["score"])
check(sc_b <= tol["score"],
      "(c) B score flipped horizontally vs A1: %.3f <= %.3f (as captured %.3f)" % (sc_b, tol["score"], sc_raw))

# (d) playfield turned a quarter turn.
pa, pb = crops["A1"]["playfield"], crops["B"]["playfield"]


def lit_box(c):
    # Background level: the darkest 5 % of the corner patches; lit means a
    # luma 24 above it.
    corner = []
    for (cx, cy) in ((0, 0), (c.w - 16, 0), (0, c.h - 16), (c.w - 16, c.h - 16)):
        for y in range(cy, cy + 16):
            for x in range(cx, cx + 16):
                corner.append(luma(c.get(x, y)))
    corner.sort()
    bg = corner[len(corner) // 2]
    xs, ys = [], []
    for y in range(0, c.h, 2):
        for x in range(0, c.w, 2):
            if luma(c.get(x, y)) > bg + 24:
                xs.append(x)
                ys.append(y)
    if not xs:
        return bg, None
    xs.sort()
    ys.sort()
    k = len(xs) // 200  # trim 0.5 % on each side against stray pixels
    return bg, (xs[k], ys[k], xs[-1 - k], ys[-1 - k])


def com(c):
    ls = [(luma(c.get(x, y)), x, y) for y in range(0, c.h, 2) for x in range(0, c.w, 2)]
    vals = sorted(l for l, _, _ in ls)
    thr = vals[int(0.9 * len(vals))]
    sel = [(x, y) for l, x, y in ls if l >= thr]
    n = len(sel)
    return sum(x for x, _ in sel) / n, sum(y for _, y in sel) / n


bga, box_a = lit_box(pa)
bgb, box_b = lit_box(pb)
check(box_a is not None and box_b is not None, "(d) lit playfield found (A1 bg %.1f, B bg %.1f)" % (bga, bgb))
if box_a and box_b:
    wa, ha = box_a[2] - box_a[0], box_a[3] - box_a[1]
    wb, hb = box_b[2] - box_b[0], box_b[3] - box_b[1]
    say("   A1 lit box %s (%dx%d), B lit box %s (%dx%d)" % (box_a, wa, ha, box_b, wb, hb))
    check(ha > wa and wb > hb, "(d) A1 playfield tall (%dx%d), B wide (%dx%d)" % (wa, ha, wb, hb))
    ra, rb = ha / max(wa, 1), wb / max(hb, 1)
    check(abs(rb - ra) <= 0.10 * ra,
          "(d) B extent is A1's turned: w_B/h_B %.3f vs h_A/w_A %.3f (within 10 %%)" % (rb, ra))
ca, cb = com(pa), com(pb)
# A1's centre of mass turned 90 degrees clockwise about the window centre
# (square window): (x, y) -> (w - 1 - y, x).
want = (pa.w - 1 - ca[1], ca[0])
moved = ((cb[0] - ca[0]) ** 2 + (cb[1] - ca[1]) ** 2) ** 0.5
err = ((cb[0] - want[0]) ** 2 + (cb[1] - want[1]) ** 2) ** 0.5
say("   bright centre of mass: A1 (%.1f, %.1f), B (%.1f, %.1f), A1 turned (%.1f, %.1f); moved %.1f px"
    % (ca[0], ca[1], cb[0], cb[1], want[0], want[1], moved))
check(err <= 0.04 * pa.w,
      "(d) B's bright centre of mass is A1's turned clockwise (error %.1f px <= %.1f)" % (err, 0.04 * pa.w))
pf_back = mad(rot90ccw(pb), pa)
pf_raw = mad(pb, pa)
check(pf_back < pf_raw,
      "(d) B turned back counter-clockwise is closer to A1 (%.3f) than as captured (%.3f); tolerance %.3f"
      % (pf_back, pf_raw, tol["playfield"]))

# (e) negative controls.
neg_bg = mad(rot180(crops["A1"]["backglass"]), crops["A1"]["backglass"])
neg_sc = mad(flop(crops["A1"]["score"]), crops["A1"]["score"])
neg_pf = mad(rot90cw(pa), pa)
check(neg_bg > tol["backglass"], "(e) A1 backglass vs its own 180 turn: %.3f > %.3f" % (neg_bg, tol["backglass"]))
check(neg_sc > tol["score"], "(e) A1 score vs its own mirror image: %.3f > %.3f" % (neg_sc, tol["score"]))
check(neg_pf > tol["playfield"], "(e) A1 playfield vs its own quarter turn: %.3f > %.3f" % (neg_pf, tol["playfield"]))

say("verdict: %s" % ("PASS" if not failed else "FAIL (%d checks)" % len(failed)))
log.close()
sys.exit(1 if failed else 0)
PY
if python3 -I "$analyse_py" "$out" "$summary" "$tol_const"; then
  verdict=0
else
  verdict=1
fi
rm -f "$out"/.A1.ppm "$out"/.A2.ppm "$out"/.B.ppm
[ "$verdict" = 0 ] || {
  echo "kp242_spec_cabinet.sh: FAIL: analytic checks failed (see $summary)" >&2
  exit 1
}
note "kp242_spec_cabinet.sh: all checks passed; captures in $out"
