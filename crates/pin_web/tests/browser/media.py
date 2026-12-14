"""Original, two-frame KPV1 clip in a player-supplied archive (REQ-MEDIA-001)."""
import struct
import zipfile
import zlib


def image(value):
    def chunk(tag, payload):
        return (struct.pack(">I", len(payload)) + tag + payload
                + struct.pack(">I", zlib.crc32(tag + payload)))

    header = struct.pack(">IIBBBBB", 32, 8, 8, 2, 0, 0, 0)
    rows = (b"\0" + bytes([value]) * (32 * 3)) * 8
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header)
            + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


def make(base, out):
    clip = struct.pack("<4s5I", b"KPV1", 32, 8, 10, 1, 2)
    for frame in (image(4), image(252)):
        clip += struct.pack("<I", len(frame)) + frame
    scene = b'''schema_version = 1
duration_ms = 400
hardware = "em"

[[layers]]
kind = "video"
file = "display/probe.kpv"
x = 0.0
y = 0.0
w = 1.0
h = 1.0

[[audio]]
chime_hz = 660
track = 1
start_ms = 15
gain = 0.8

[[audio]]
action = "stop"
track = 1
start_ms = 120
'''
    script = b'''
function on_init()
  pinball.show_scene(pinball.scene.scene_attract)
end
function on_switch(i, value) end
function on_tick()
  if pinball.tick() == 205 then
    pinball.set_score(1, 123)
    pinball.show_scene(pinball.scene.scene_attract)
  end
end
'''
    for broken in (False, True):
        target = out / ("bad-media.zip" if broken else "media.zip")
        with zipfile.ZipFile(base) as source, zipfile.ZipFile(target, "w") as dest:
            for info in source.infolist():
                if info.filename not in ("display/scene_attract.toml", "rules.lua"):
                    dest.writestr(info, source.read(info))
            dest.writestr("display/scene_attract.toml", scene)
            dest.writestr("rules.lua", script)
            dest.writestr("display/probe.kpv", clip[:-3] if broken else clip)
    (out / "media.html").write_text(
        '<!doctype html><title>Timeline</title><link rel="icon" href="../ball.svg">'
        '<canvas width="800" height="540"></canvas>')
