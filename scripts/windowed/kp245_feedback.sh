#!/usr/bin/env bash
# KP-245. Real presented frames, private mock display and no physical I/O.
set -euo pipefail
umask 077

die() { echo "kp245_feedback: $*" >&2; exit 1; }
[[ $# == 1 && ${KP245_PROFILE:-} == dev ]] ||
    die "usage: KP245_PROFILE=dev $0 <fresh-output-directory>"
[[ $OSTYPE == linux* && -x /usr/bin/bwrap ]] || die "Linux and bubblewrap are required"
root=$(cd "$(dirname "$0")/../.." && pwd -P)
cd "$root"
for tool in Xvfb xwd convert vulkaninfo cargo; do
    type -P "$tool" >/dev/null || die "missing $tool"
done
icd=${VK_DRIVER_FILES:?set VK_DRIVER_FILES to one Mesa lavapipe ICD manifest}
[[ $icd == /*/share/vulkan/icd.d/lvp_icd*.json && $icd != *:* ]] || die "require one lavapipe ICD"
/usr/bin/python3 -I - "$icd" <<'PY'
import json, pathlib, sys, tomllib
path = pathlib.Path(sys.argv[1])
if pathlib.Path(json.loads(path.read_text())["ICD"]["library_path"]).name != "libvulkan_lvp.so":
    sys.exit("require Mesa lavapipe")
PY

mkdir -m 700 -- "$1"
out=$(cd -- "$1" && pwd -P)
[[ -O $out && $(stat -c %a "$out") == 700 ]] || die "output must be private"
exec > >(tee "$out/run.log") 2>&1
date -u
export CARGO_NET_OFFLINE=true
cargo build --locked --offline -p pin_app --bin pin_app --message-format=json-render-diagnostics >"$out/build.jsonl"
player=$(/usr/bin/python3 -I - "$out/build.jsonl" <<'PY'
import json, sys
with open(sys.argv[1]) as log:
    [player] = [m["executable"] for m in map(json.loads, log)
                if m["reason"] == "compiler-artifact" and m["target"]["name"] == "pin_app"
                and m["executable"] and "bin" in m["target"]["kind"] and not m["profile"]["test"]]
print(player)
PY
)
[[ -x $player && -f $player && ! -L $player ]] || die "missing exact development executable"
tables/greybox/build.sh "$out/bundle"
cat >>"$out/bundle/table.toml" <<'TOML'

[dof]
rom_name = "kp245"
map = [{coil = "left_flipper_coil", type = "S", number = 1}]
TOML
cargo run --locked --offline -q -p pin_tablegen -- validate "$out/bundle"
sha256sum "$player" "$out/bundle/table.toml" "$icd" >"$out/inputs.sha256"

# Give each tool only the software it needs. No host /dev, /sys, home,
# display socket, session bus, network or writable checkout. User namespaces
# must be available. There is deliberately no fallback player invocation.
box=(--unshare-all --new-session --die-with-parent --cap-drop ALL --clearenv
     --ro-bind /usr /usr --symlink usr/bin /bin --symlink usr/sbin /sbin
     --symlink usr/lib /lib --symlink usr/lib64 /lib64
     --dev /dev --proc /proc --tmpfs /sys --tmpfs /tmp --tmpfs /run --tmpfs /var
     --dir /var/cache --dir /var/log --dir /tmp/home --dir /tmp/xdg --chmod 0700 /tmp/xdg
     --bind "$out" /proof --chdir /proof --ro-bind "$out/bundle" /bundle
     --ro-bind "$player" /player/pin_app --ro-bind "$root/scripts/windowed/xtest_keys.py" /keys/xtest_keys.py
     --ro-bind "$root/scripts/windowed/xtest_keys.sh" /keys/xtest_keys.sh
     --setenv HOME /tmp/home --setenv XDG_RUNTIME_DIR /tmp/xdg --setenv LANG C.UTF-8
     --setenv VK_DRIVER_FILES "$icd" --setenv VK_ICD_FILENAMES "$icd"
     --setenv WGPU_BACKEND vulkan --setenv PIN_FORCE_FALLBACK_ADAPTER 1 --setenv PIN_REQUIRE_GPU 1
     --setenv LP_NUM_THREADS 2 --setenv SDL_AUDIO_DRIVER dummy --setenv SDL_VIDEO_DRIVER x11
     --setenv SDL_JOYSTICK_HIDAPI 0 --setenv SDL_HIDAPI_LIBUSB 0
     --setenv PIN_MOCK_DISPLAYS 800x600+0+0@60/400x300)
for path in /etc/{ld.so.cache,ld.so.conf,ld.so.conf.d,hosts,nsswitch.conf,passwd,group,fonts,X11,alternatives,localtime,mime.types,os-release,ImageMagick-6,xkb} /var/cache/fontconfig; do
    if [[ -e $path ]]; then box+=(--ro-bind "$path" "$path"); fi
done
# Non-system software installations may have their own usr prefix.
search=/usr/bin:/bin
declare -A installed=()
for tool in Xvfb xwd convert vulkaninfo; do
    exe=$(type -P "$tool")
    prefix=$(dirname "$(dirname "$exe")")
    case $prefix in
        /usr|/usr/*) ;;
        /*/usr|/*/im6-bookworm)
            [[ $prefix == "$(realpath "$prefix")" ]] || die "require a canonical tool prefix"
            if [[ ! -v installed[$prefix] ]]; then
                box+=(--ro-bind "$prefix" "$prefix")
                installed[$prefix]=1
            fi ;;
        *) die "install tools in a dedicated usr prefix" ;;
    esac
    search=$prefix/bin:$search
done
box+=(--setenv PATH "$search")
for name in LD_LIBRARY_PATH XDG_DATA_DIRS XDG_CONFIG_DIRS MAGICK_CONFIGURE_PATH MAGICK_CODER_MODULE_PATH MAGICK_FILTER_MODULE_PATH; do
    if [[ -n ${!name:-} ]]; then box+=(--setenv "$name" "${!name}"); fi
done
/usr/bin/bwrap "${box[@]}" -- /usr/bin/bash -seu -o pipefail <<'WINDOW'
umask 077
mkdir raw settings
KP_WINDOWED_DIR=/keys
# shellcheck source=/dev/null
. "$KP_WINDOWED_DIR/xtest_keys.sh"

player_pid=
x_pid=
cleanup() {
    if [[ -n $player_pid ]]; then kill -KILL "$player_pid" 2>/dev/null || :; fi
    if [[ -n $x_pid ]]; then kill -TERM "$x_pid" 2>/dev/null || :; fi
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
Xvfb -displayfd 3 -screen 0 800x600x24 -nolisten tcp 3>display.txt >xvfb.log 2>&1 &
x_pid=$!
for ((i=0; i<120; i++)); do
    [[ ! -s display.txt ]] || break
    kill -0 "$x_pid"
    sleep 0.1
done
read -r display <display.txt
[[ $display =~ ^[0-9]+$ ]]
export DISPLAY=:$display
vulkaninfo --summary >vulkan.log 2>&1
grep -i 'deviceName.*llvmpipe' vulkan.log
grep -i 'deviceType.*CPU' vulkan.log
[[ $(grep -ci 'deviceType' vulkan.log) == 1 ]]

cat >config.toml <<'TOML'
[telemetry]
enabled = false
[dof]
enabled = false
TOML

# Confirm the actual saved file before and after every launch and capture.
# Even when the switch is On, no telemetry link can exist in this run.
settings() {
    python3 -I - "$1" "$2" <<'PY'
from pathlib import Path
import sys, tomllib
p = Path("config.toml")
if p.is_symlink() or not p.is_file():
    sys.exit("private config required")
data = tomllib.loads(p.read_text())
if any(data[section]["enabled"] is not False for section in ("telemetry", "dof")):
    sys.exit("expected both paths explicitly disabled")
cabinet = data.get("cabinet", {})
if cabinet.get("feedback_enabled", False) is not (sys.argv[2] == "on"):
    sys.exit("unexpected switch at " + sys.argv[1])
expected = [] if sys.argv[2] == "empty" else ["S1=1"]
if cabinet.get("feedback_bindings", []) != expected:
    sys.exit("unexpected binding at " + sys.argv[1])
PY
    cp config.toml "settings/$1.toml"
}
await_log() {
    for ((i=0; i<1800; i++)); do
        if grep -Eq "$1" "$log"; then return; fi
        kill -0 "$player_pid" || break
        sleep 0.1
    done
    tail -30 "$log" >&2
    exit 1
}
tap() {
    for ((j=0; j<${2:-1}; j++)); do
        printf '%s tap %s\n' "$run" "$1" >>keys.log
        key tap "$1"
        sleep 0.22
    done
}
frame() {
    sleep 1.5
    kill -0 "$player_pid"
    settings "$1" "$2"
    xwd -root -silent | convert xwd:- "raw/$1.png"
    printf 'captured %s (%s)\n' "$1" "$2"
}
start() {
    run=$1
    log=app-$run.log
    settings "$run-before" "$2"
    [[ ! -e .config.toml.kp245-pending && ! -L .config.toml.kp245-pending ]]
    /player/pin_app --config /proof/config.toml --table /bundle \
        --latency-trace "/proof/trace-$run.csv" --run-ms 600000 >"$log" 2>&1 &
    player_pid=$!
    await_log 'pin_app: latency trace: first frame presented'
    grep -Fx 'pin_app: window 0: Playfield at 0,0 800x600 rotation=0 mirror=false' "$log"
    grep -Fx "pin_app: USB feedback: $3" "$log"
    if [[ $run == A ]]; then frame playfield empty; fi
    tap Escape
    await_log 'pin_app: pause: paused tick=[0-9]+ reasons=menu'
    tap Control_R 6
}
stop() {
    tap Escape
    await_log 'pin_app: pause: resumed tick=.* ticks_during_pause=0'
    kill -TERM "$player_pid"
    for ((i=0; i<300; i++)); do
        kill -0 "$player_pid" 2>/dev/null || break
        sleep 0.1
    done
    if kill -0 "$player_pid" 2>/dev/null; then echo "player did not quit" >&2; exit 1; fi
    wait "$player_pid"
    player_pid=
    grep -Fx 'pin_app: telemetry: disabled' "$log"
    grep -E 'pin_app: [0-9]+ sim ticks .* [1-9][0-9]* frames' "$log"
    if grep -E 'pin_app: USB feedback' "$log" | grep -Ev '^pin_app: USB feedback: (Off|NoTelemetry)$'; then
        echo "unexpected USB feedback status" >&2
        exit 1
    fi
    if grep -E 'pin_app: config:' "$log" | grep -v 'saving /proof/config.toml:'; then
        echo "unexpected settings warning" >&2
        exit 1
    fi
    settings "$run-after" "$1"
}

start A empty Off
tap Shift_R
frame suggest empty
tap Shift_R
frame layout empty
tap Shift_R 16
frame usb empty
tap Shift_R
frame unbound empty
tap Control_R
frame mapped off
tap Shift_R 7
frame last off
tap Shift_R 3
frame clamped off
tap Shift_L 8
tap Control_R
await_log 'pin_app: USB feedback: NoTelemetry'
frame enabled on
stop on

start B on NoTelemetry
tap Shift_R 18
frame reload-on on
tap Shift_R
tap Control_R
frame cleared empty
tap Control_R
frame remapped off
tap Shift_L
tap Control_R
frame reenabled on
tap Control_L
frame disabled off
stop off

start C off Off
tap Shift_R 18
frame reload-off off
# Reserved writer scratch path. Fails even for an otherwise writable config.
mkdir .config.toml.tmp
tap Control_R
await_log 'pin_app: config: saving /proof/config.toml:'
frame rejected off
[[ -f .config.toml.kp245-pending ]]
stop off

# D30. Analyze the actual X root images before saving regression frames.
# All coordinates are for the 800 x 600 compact view, never a cropped app.
python3 -I - <<'PY' | tee metrics.txt
from pathlib import Path
import subprocess

def require(value, message):
    if not value:
        raise SystemExit(message)

images, focus = {}, {}
def region(data, rect):
    x, y, right, bottom = rect
    return b"".join(data[3*(i*800+x):3*(i*800+right)] for i in range(y, bottom))

def check_content(name, label, rect, min_light):
    pixels = region(images[name], rect)
    spread = max(pixels) - min(pixels)
    light = sum(v > 140 for v in pixels[1::3])
    print(name, label, "channel span", spread, "light pixels", light, "limits 75", min_light)
    require(spread >= 75 and light >= min_light, name + " low contrast or missing " + label)

def highlight(name):
    # The left column draws the focused row on a blue background (40,70,120).
    # Allow for antialiasing and conversion by the Vulkan surface.
    mask = []
    for y in range(180, 490):
        line = region(images[name], (90, y, 240, y+1))
        xs = [x for x, (r,g,b) in enumerate(zip(line[::3], line[1::3], line[2::3]))
              if 65 <= b <= 215 and g >= r+10 and b >= g+18 and b >= r+40]
        if len(xs) >= 6:
            mask.append((y, len(xs)))
    require(len(mask) >= 5 and sum(k for _,k in mask) >= 100, name + " missing row highlight")
    focus[name] = max(mask, key=lambda item: item[1])[0]
    print(name, "focus y", focus[name], "blue pixels", sum(k for _, k in mask), "limits 5 rows / 100 pixels")

for path in sorted(Path("raw").glob("*.png")):
    name = path.stem
    size = subprocess.check_output(["convert", str(path), "-format", "%wx%h", "info:"])
    require(size == b"800x600", name + " unexpected size")
    raw = subprocess.check_output(["convert", str(path), "-depth", "8", "rgb:-"])
    require(len(raw) == 800*600*3, name + " incomplete RGB capture")
    images[name] = raw
    if name == "playfield":
        check_content(name, "playfield", (0,0,800,600), 100)
        continue
    check_content(name, "header", (90,68,710,108), 180)
    check_content(name, "information", (90,103,710,222), 300)
    check_content(name, "controls", (90,215,710,485), 140)
    highlight(name)

def changed(a, b, rect, low, high=800*600):
    lhs, rhs = (region(images[k], rect) for k in (a,b))
    count = sum(abs(x-y) >= 20 for x,y in zip(lhs[1::3], rhs[1::3]))
    print(a, b, "pixels changing green by >=20", count, "limits", low, high)
    require(low <= count <= high, a + " vs " + b + " unexpected difference")

controls = (90,180,700,485)
changed("playfield", "suggest", (90,70,710,528), 3000)
changed("suggest", "layout", controls, 160)
changed("layout", "usb", controls, 1200)
changed("usb", "unbound", controls, 150)
changed("unbound", "mapped", (180,180,700,485), 40)
changed("mapped", "last", controls, 500)
changed("last", "clamped", controls, 0, 1000)
require(abs(focus["last"] - focus["clamped"]) <= 2, "last row moved after overflow taps")
changed("reload-on", "cleared", controls, 150)
changed("cleared", "remapped", (180,180,700,485), 40)
changed("reenabled", "disabled", (90,100,710,260), 40)
changed("reload-off", "rejected", (90,100,710,260), 40)
require(len(images) == 16, "incomplete sequence")

# Keep the broad checks above. Isolate the summary between separators so
# neither the wrapped header nor a bright neighboring row can stand in for it.
preference = (92,190,708,203)
inactivity = (92,203,708,216)
for name in images:
    if name == "playfield":
        continue
    check_content(name, "summary body", (92,122,708,247), 300)
    check_content(name, "preference and save", preference, 300)
    check_content(name, "effective inactivity", inactivity, 300)
    check_content(name, "hardware warning and pulse limits", (92,216,708,229), 300)
    check_content(name, "protection and cutoff", (92,229,708,242), 300)
    check_content(name, "controls below summary", (92,248,708,467), 140)

# Require the edited values and reasons themselves to change, independently
# of movement or a selection highlight elsewhere in the panel.
output_one = (321,440,420,462)
for before, after, label, rect in [
    ("unbound", "mapped", "Output 1 value", output_one),
    ("cleared", "remapped", "Output 1 value", output_one),
    ("reenabled", "disabled", "preference and save", preference),
    ("reenabled", "disabled", "effective inactivity", inactivity),
    ("reload-off", "rejected", "preference and save", preference),
]:
    print(label, end=" ")
    changed(before, after, rect, 40)

# A partly scrolled row can pass the broad highlight and change checks.
# Find the entire selection inside the viewport, allowing it to touch either edge.
incomplete = []
for name, data in images.items():
    if name == "playfield":
        continue
    rows = []
    for y in range(253, 462):
        line = region(data, (90, y, 240, y+1))
        blue = sum(65 <= b <= 215 and g >= r+10 and b >= g+18 and b >= r+40
                   for r,g,b in zip(line[::3], line[1::3], line[2::3]))
        if blue >= 6:
            rows.append(y)
    print(name, "focused label rows", len(rows), "limit 19 contiguous", rows)
    if len(rows) != 19 or rows[-1] - rows[0] != 18:
        incomplete.append(name + " focus")

    # Measure label and value separately, excluding arrows and neighboring rows.
    if name not in ("unbound", "mapped", "cleared", "remapped", "last", "clamped"):
        continue
    label = "Output 8" if name in ("last", "clamped") else "Output 1"
    if name in ("mapped", "remapped"):
        value = ("S1", 321, 346, 115, 11)
    else:
        value = ("Unbound", 321, 390, 115, 12)
    for text, left, right, green, minimum in [(label, 92, 153, 160, 14), value]:
        count = sum(any(g >= green for g in region(data, (left, y, right, y+1))[1::3])
                    for y in rows)
        print(name, text, "ink rows", count, "minimum", minimum)
        if count < minimum:
            incomplete.append(name + " " + text)
require(not incomplete, "clipped selected controls: " + ", ".join(incomplete))

print("PASS: presented images, inert settings and launch logs checked")
PY
mkdir regression
cp raw/*.png regression/
sha256sum regression/*.png >regression.sha256
WINDOW
