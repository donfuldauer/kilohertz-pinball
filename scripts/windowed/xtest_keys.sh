# shellcheck shell=sh
# Shared key sender for the windowed evidence scripts (#582). Source it (POSIX sh,
# no side effects beyond defining things) after setting KP_WINDOWED_DIR to this
# directory:
#   KP_WINDOWED_DIR=$(cd "$(dirname "$0")" && pwd); . "$KP_WINDOWED_DIR/xtest_keys.sh"
#
# `key <down|up|tap> <key>`: one synthetic key event, <key> an X keysym name
# (F1, space, Control_R) or `code:<n>` for a raw keycode. Keys never go through
# xdotool: it cannot send a bare right-hand modifier (`xdotool key Control_R`
# sends Control_L then Control_R, `Shift_R` sends Shift_L then Shift_R) and it
# reads a numeric `keydown N` as a keysym name, not keycode N. They always go
# through XTest by keycode (xtest_keys.py). xdotool is for window search and
# activation only. Requires python3.
: "${KP_WINDOWED_DIR:?xtest_keys.sh: set KP_WINDOWED_DIR to the scripts/windowed directory}"
KP_XTEST_KEYS_PY=$KP_WINDOWED_DIR/xtest_keys.py
key() { python3 -I "$KP_XTEST_KEYS_PY" "$1" "$2"; }
