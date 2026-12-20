"""Shared XTest key sender for the windowed evidence scripts (#582).

Usage: python3 -I xtest_keys.py <down|up|tap> <key>

<key> is an X keysym name (F1, space, Control_R, Shift_R) or `code:<n>` for a
raw keycode (decimal, 8..255). Exactly one keycode is faked per event through
XTest. A name goes XStringToKeysym -> XKeysymToKeycode and nothing else (that
is what makes Shift_R one key); `code:<n>` is the keycode itself and never
goes through a keysym lookup. xdotool is never used: it sends Shift_L before
Shift_R and reads a numeric argument as a keysym name.

The resolution functions are pure (the lookups are passed in) so they are
tested without an X server; libX11 is loaded only in load_x()/main().
"""
import sys

KEYCODE_MIN = 8
KEYCODE_MAX = 255
ACTIONS = ("down", "up", "tap")


def parse_key(spec):
    """Return ("code", n) for `code:<n>` or ("sym", name); raise ValueError."""
    if not spec:
        raise ValueError("empty key")
    if spec.startswith("code:"):
        text = spec[5:]
        if not text.isascii() or not text.isdigit():
            raise ValueError("bad keycode in " + spec)
        n = int(text)
        if not KEYCODE_MIN <= n <= KEYCODE_MAX:
            raise ValueError("keycode out of range 8..255 in " + spec)
        return ("code", n)
    return ("sym", spec)


def resolve_keycode(spec, string_to_keysym, keysym_to_keycode):
    """Resolve `spec` to one keycode using the two injected lookups."""
    kind, value = parse_key(spec)
    if kind == "code":
        return value
    keysym = string_to_keysym(value.encode())
    # An unknown name gives keysym 0 (NoSymbol); XKeysymToKeycode(0) can still
    # return a real keycode, so it must not be looked up.
    code = keysym_to_keycode(keysym) if keysym else 0
    if code == 0:
        raise ValueError("unknown key " + spec)
    return code


def load_x():
    """Load libX11/libXtst and return (x11, xtst) with typed signatures."""
    import ctypes

    x11 = ctypes.CDLL("libX11.so.6")
    xt = ctypes.CDLL("libXtst.so.6")
    x11.XOpenDisplay.restype = ctypes.c_void_p
    x11.XStringToKeysym.restype = ctypes.c_ulong
    x11.XKeysymToKeycode.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
    xt.XTestFakeKeyEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_int, ctypes.c_ulong]
    xt.XTestFakeMotionEvent.argtypes = [
        ctypes.c_void_p, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_ulong]
    x11.XFlush.argtypes = [ctypes.c_void_p]
    x11.XCloseDisplay.argtypes = [ctypes.c_void_p]
    return x11, xt


def main(argv):
    if len(argv) != 3 or argv[1] not in ACTIONS:
        sys.exit("usage: xtest_keys.py <down|up|tap> <key>")
    action, spec = argv[1], argv[2]
    try:
        parse_key(spec)  # reject bad input before touching X
    except ValueError as e:
        sys.exit(str(e))
    import time

    x11, xt = load_x()
    d = x11.XOpenDisplay(None)
    if not d:
        sys.exit("cannot open the X display")
    try:
        code = resolve_keycode(
            spec, x11.XStringToKeysym, lambda ks: x11.XKeysymToKeycode(d, ks))
    except ValueError as e:
        x11.XCloseDisplay(d)
        sys.exit(str(e))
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


if __name__ == "__main__":
    main(sys.argv)
