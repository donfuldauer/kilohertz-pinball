#!/usr/bin/env python3
"""Turn an author-owned movie, recording or chime into a table scene.

Run offline with Python 3.11+. Media files need ffmpeg and ffprobe on PATH.
Output is a new directory. Copy bundle/ into the table, merge table.inc.toml
by ID and insert the relevant hook from triggers.txt in the existing rules.
"""

import argparse
from fractions import Fraction
import json
from math import ceil
from pathlib import Path
import re
import struct
import subprocess
import tempfile
import wave

MIB = 1 << 20
RATE = 48000
HEADER = struct.Struct("<4s5I")
PRESETS = {"em": ("320x180", 12), "dmd": ("128x32", 24), "modern": ("320x180", 24)}


def check(condition, message):
    if not condition:
        raise ValueError(message)


def frame_rate(value):
    try:
        return Fraction(value)
    except (ValueError, ZeroDivisionError):
        raise argparse.ArgumentTypeError("expected a frame rate such as 24 or 30000/1001") from None


def parse_args(argv):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("source", type=Path, nargs="?", help="movie, silent animation or audio recording")
    parser.add_argument("--out", type=Path, required=True, help="new directory")
    parser.add_argument("--name", required=True, help="short name, e.g. jackpot for scene_jackpot")
    parser.add_argument("--event", default="custom", help="attract, play, game_over, mode, switch:ID, timer:MS or custom")
    parser.add_argument("--hardware", choices=PRESETS, default="modern")
    parser.add_argument("--size", help="WIDTHxHEIGHT up to 1920x1080, letterboxed to fit")
    parser.add_argument("--fps", type=frame_rate, help="1 to 60, e.g. 24 or 30000/1001")
    parser.add_argument("--desktop", action="store_true", help="allow up to 64 MiB of video instead of 24")
    parser.add_argument("--no-score", action="store_true", help="omit the live score strip")
    parser.add_argument("--repeat", action="store_true", help="repeat the entire scene until replaced")
    parser.add_argument("--delay-ms", type=int, default=0, help="delay both movie and audio")
    parser.add_argument("--mute", action="store_true", help="ignore the movie soundtrack")
    parser.add_argument("--bus", choices=("music", "callout", "sfx"), default="music")
    parser.add_argument("--track", type=int, default=0)
    parser.add_argument("--gain", type=float, default=0.7)
    parser.add_argument("--priority", type=int, default=0)
    parser.add_argument("--fade-ms", type=int, default=0)
    parser.add_argument("--no-interrupt", action="store_true", help="do not displace a busy track")
    parser.add_argument("--bed", action="store_true", help="loop the audio across scene changes until stopped")
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--chime-hz", type=int, help="EM bell instead of a recording (110 to 1760 Hz)")
    group.add_argument("--stop", action="store_true", help="make a stop cue targeting --track")
    args = parser.parse_args(argv)
    check(re.fullmatch("[a-z][a-z0-9_]{0,39}", args.name), "use a short lowercase name with digits and underscores")
    check(re.fullmatch(r"(attract|play|game_over|mode|custom|switch:[a-z][a-z0-9_]{0,63}|timer:[1-9][0-9]{0,8})", args.event),
          "invalid event (see --help)")
    check(not args.out.exists() and not args.out.is_symlink(), f"{args.out} exists, select a new --out")
    check(0 <= args.delay_ms <= 60000 and 0 <= args.fade_ms <= 10000, "delay 0..60000 and fade 0..10000 ms")
    check(0 <= args.track <= 7 and 0 <= args.priority <= 255, "track 0..7 and priority 0..255")
    check(0 <= args.gain <= 1, "gain must be between 0 and 1")
    check(bool(args.source) != (args.chime_hz is not None or args.stop), "choose exactly one source, --chime-hz or --stop")
    if args.chime_hz is not None:
        check(args.hardware == "em" and 110 <= args.chime_hz <= 1760, "chimes require --hardware em and 110..1760 Hz")
    if args.stop:
        check(not args.repeat, "cannot repeat a stop")
    if args.source is None:
        check(not args.bed and not args.mute, "--bed and --mute require a recording")
        check(not args.no_score, "a cue without video needs the score layer")
    else:
        check(args.source.is_file(), f"file not found: {args.source}")
    size, fps = PRESETS[args.hardware]
    args.fps = fps = args.fps if args.fps is not None else Fraction(fps)
    check(1 <= fps <= 60 and fps.numerator <= 0xffffffff, "use a frame rate in 1..60 with a u32 numerator")
    match = re.fullmatch(r"([0-9]+)x([0-9]+)", args.size or size)
    check(match, "expected WIDTHxHEIGHT")
    args.width, args.height = map(int, match.groups())
    check(1 <= args.width <= 1920 and 1 <= args.height <= 1080, "video exceeds 1920x1080 or has an empty axis")
    return args


def jpeg_frames(stream):
    """Split the metadata-free baseline JPEG stream emitted by our MJPEG encoder."""
    buf = bytearray()
    while chunk := stream.read(65536):
        buf.extend(chunk)
        while (end := buf.find(b"\xff\xd9")) >= 0:
            check(buf.startswith(b"\xff\xd8"), "invalid ffmpeg JPEG stream")
            check(end + 2 <= 8 * MIB, "frame exceeds 8 MiB")
            yield buf[:end + 2]
            del buf[:end + 2]
        check(len(buf) <= 8 * MIB, "frame exceeds 8 MiB")
    check(not buf, "truncated ffmpeg output")


def ffmpeg(args, options, consume):
    cmd = ["ffmpeg", "-nostdin", "-v", "error", "-xerror", "-threads", "1",
           "-filter_threads", "1", "-protocol_whitelist", "file,pipe", "-i", str(args.source.resolve()),
           "-map_metadata", "-1", *options, "-threads", "1", "pipe:1"]
    with subprocess.Popen(cmd, stdout=subprocess.PIPE) as proc:
        try:
            result = consume(proc.stdout)
            check(proc.wait() == 0, "ffmpeg could not decode this input")
            return result
        finally:
            if proc.poll() is None:
                proc.kill()


def encode_video(args, path):
    w, h, rate = args.width, args.height, args.fps
    limit = (64 if args.desktop else 24) * MIB
    filters = (f"fps={rate}:start_time=0,scale={w}:{h}:force_original_aspect_ratio=decrease,"
               f"pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:black,setsar=1")
    with path.open("wb") as out:
        out.write(bytes(HEADER.size))

        def consume(stream):
            count = 0
            for frame in jpeg_frames(stream):
                count += 1
                check(count <= 3600, "more than 3600 frames, trim the clip or lower --fps")
                check(out.tell() + 4 + len(frame) <= limit, "video too large, trim the clip or reduce --size or --fps")
                out.write(struct.pack("<I", len(frame)))
                out.write(frame)
            return count

        count = ffmpeg(args, ["-map", "0:V:0", "-an", "-vf", filters, "-frames:v", "3601",
                              "-c:v", "mjpeg", "-q:v", "3", "-pix_fmt", "yuvj444p", "-f", "image2pipe"], consume)
        check(count, "no video frames at this rate")
        out.seek(0)
        out.write(HEADER.pack(b"KPV1", w, h, rate.numerator, rate.denominator, count))
    return ceil(1000 * count / rate)


def encode_audio(args, path, duration):
    # Keep the PCM length identical to the integer timeline, including silence.
    channels = 2 if args.hardware == "modern" else 1
    frames = duration * (RATE // 1000)
    cap = min(RATE * 600, 64 * MIB // (4 * channels))
    check(frames <= cap, "audio exceeds the resident decode budget, trim the clip")
    path.parent.mkdir()
    with wave.open(str(path), "wb") as wav:
        wav.setparams((channels, 2, RATE, 0, "NONE", ""))
        def consume(stream):
            while block := stream.read(65536):
                check(wav.tell() + len(block) // (channels * 2) <= cap, "audio exceeds the resident decode budget")
                wav.writeframesraw(block)
        filters = f"aresample={RATE}:async=1:first_pts=0"
        if frames:
            filters += f",apad,atrim=end_sample={frames}"
        ffmpeg(args, ["-map", "0:a:0", "-vn", "-af", filters, "-ac", str(channels),
                      "-c:a", "pcm_s16le", "-f", "s16le"], consume)
        check(wav.tell(), "no audio samples")
        return ceil(1000 * wav.tell() / RATE)


def hooks(args):
    event, _, value = args.event.partition(":")
    scene = f"scene_{args.name}"
    lua = f'pinball.show_scene(pinball.scene.{scene})'
    rust = f'if let Some(scene) = pin::id_of(pin::Kind::Scene, "{scene}") {{ pin::show_scene(scene); }}'
    where = {"attract":"on_init and re-entering attract", "play":"starting a game",
             "game_over":"ending a game", "mode":"entering the mode",
             "custom":"the desired rule edge", "timer":"on_tick", "switch":"on_switch(id, closed) / on_switch_edge(sw, closed)"}[event]
    if event == "switch":
        lua = f'if closed and id == pinball.sw["{value}"] then {lua} end'
        rust = f'if closed && pin::sw("{value}") == Some(sw) {{ {rust} }}'
    if event == "timer":
        lua = f'if pinball.tick() == {value} then {lua} end'
        rust = f'if pin::tick() == {value} {{ {rust} }}'
    return f"Insert when {where}. Use the same placement in both rulesets.\n\nLua\n{lua}\n\nRust (use pin_guest_sdk as pin;)\n{rust}\n"


def build(args, root):
    bundle = root / "bundle"
    display = bundle / "display"
    display.mkdir(parents=True)
    name = args.name
    video = audio = False
    duration = 1500 if args.chime_hz else max(1, args.fade_ms)
    if args.source:
        info = subprocess.run(["ffprobe", "-v", "error", "-protocol_whitelist", "file,pipe",
                               "-show_entries", "stream=codec_type:stream_disposition=attached_pic",
                               "-of", "json", str(args.source.resolve())], stdout=subprocess.PIPE, check=True)
        kinds = {s.get("codec_type") for s in json.loads(info.stdout).get("streams", []) if not s.get("disposition", {}).get("attached_pic")}
        video = "video" in kinds
        audio = "audio" in kinds and not args.mute
        check(video or audio, "no usable streams")
        check(video or not args.no_score, "a cue without video needs the score layer")
        check(not args.bed or audio, "--bed requires audio")
        duration = encode_video(args, display / f"{name}.kpv") if video else 0
        if audio:
            duration = encode_audio(args, bundle / f"audio/{name}.wav", duration)
    scene = ['schema_version = 1', f'hardware = "{args.hardware}"', f'duration_ms = {duration + args.delay_ms}',
             f'repeat = {str(args.repeat).lower()}']
    manifest = ['[[scenes]]', f'id = "scene_{name}"', f'file = "display/{name}.toml"']
    if video:
        scene += ['\n[[layers]]', 'kind = "video"', f'file = "display/{name}.kpv"', f'start_ms = {args.delay_ms}', 'w = 1.0', 'h = 1.0']
    if not args.no_score:
        scene += ['\n[[layers]]', 'kind = "rect"', 'color = "#000000"', 'alpha = 0.8', 'y = 0.70', 'h = 0.30',
                  '\n[[layers]]', 'kind = "text"', 'text = "{score}"', 'size = 0.25', 'y = 0.85']
    if audio or args.chime_hz or args.stop:
        scene += ['\n[[audio]]', f'track = {args.track}', f'start_ms = {args.delay_ms}', f'fade_ms = {args.fade_ms}']
        if args.stop:
            scene += ['action = "stop"']
        else:
            scene += ['action = "play"', f'gain = {args.gain}', f'priority = {args.priority}',
                      f'interrupt = {str(not args.no_interrupt).lower()}']
            if audio:
                manifest += ['\n[[sounds]]', f'id = "sound_{name}"', f'file = "audio/{name}.wav"', f'bus = "{args.bus}"']
                scene += [f'sound = "sound_{name}"']
                if args.bed:
                    scene += ['looped = true', 'persistent = true']
            else:
                scene += [f'chime_hz = {args.chime_hz}']
    for path, text in [(display / f"{name}.toml", "\n".join(scene) + "\n"),
                       (root / "table.inc.toml", "\n".join(manifest) + "\n"),
                       (root / "triggers.txt", hooks(args))]:
        path.write_text(text, encoding="utf8", newline="\n")


def main(argv=None):
    args = parse_args(argv)
    args.out.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=args.out.parent) as temp:
        root = Path(temp) / "result"
        build(args, root)
        root.rename(args.out)
    print(f"Created {args.out}. Copy bundle/ contents, merge table.inc.toml by ID and follow triggers.txt.")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.SubprocessError, wave.Error) as error:
        raise SystemExit(f"import_media: {error}") from None
