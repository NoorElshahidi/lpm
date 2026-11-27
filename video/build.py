"""Builds the LPM demo video from video/script.md.

    python3 video/build.py setup      # start the demo container
    python3 video/build.py record     # slides + real terminal recordings -> video/out/clips
    python3 video/build.py assemble   # clean.mp4 and teleprompter.mp4
    python3 video/build.py merge VOICE_FILE   # final.mp4 = clean video + your voice

Each beat in the script is one visual plus narration. Its length comes from
the narration's word count, so the teleprompter version can be read at a
normal pace; the voice recorded over it then lines up with the clean video.
"""
import json
import re
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
VIDEO = ROOT / "video"
OUT = VIDEO / "out"
CLIPS = OUT / "clips"
CONTAINER = "lpmdemo"
WORDS_PER_SECOND = 2.3  # about 140 words a minute
TYPING_MS = 35
FPS = 30

# vhs key names for the `keys:` lines.
KEY_NAMES = {"Enter": "Enter", "Escape": "Escape", "Down": "Down", "Up": "Up",
             "Home": "Up 30", "PageUp": "PageUp", "PageDown": "PageDown"}


def sh(*args, **kw):
    return subprocess.run(args, check=True, **kw)


def parse_script():
    beats = []
    text = (VIDEO / "script.md").read_text()
    for chunk in text.split("\n### ")[1:]:
        lines = chunk.strip().split("\n")
        beat = {"id": lines[0].strip(), "visuals": [], "text": ""}
        prose = []
        for line in lines[1:]:
            kind, _, value = line.partition(": ")
            if kind in ("slide", "run", "keys", "type") and value:
                beat["visuals"].append((kind, value.strip()))
            elif line.strip() and not line.startswith("#"):
                prose.append(line.strip())
        beat["text"] = " ".join(prose)
        words = len(beat["text"].split())
        is_terminal = any(k in ("run", "keys") for k, _ in beat["visuals"])
        beat["seconds"] = round(words / WORDS_PER_SECOND + (3.0 if is_terminal else 1.5), 1)
        beats.append(beat)
    return beats


def groups(beats):
    """Consecutive beats that share one recording: a slide alone, or a `run`
    beat followed by `keys`-only beats (the same lpm top session)."""
    out = []
    for beat in beats:
        kinds = {k for k, _ in beat["visuals"]}
        if out and kinds == {"keys"}:
            out[-1].append(beat)
        else:
            out.append([beat])
    return out


def pids():
    """Look up the demo processes by name inside the container."""
    raw = subprocess.run(["docker", "exec", CONTAINER, "/target/release/lpm", "list", "--json", "--sample-ms", "0"],
                         check=True, capture_output=True, text=True).stdout
    rows = json.loads(raw)
    def find(pred):
        hits = [r["pid"] for r in rows if pred(r)]
        return str(min(hits)) if hits else "0"
    cmd = lambda r: " ".join(r["cmdline"])
    return {
        "ZOMBIE": find(lambda r: r["state"] == "Zombie"),
        "ENCODER": find(lambda r: "# encoder" in cmd(r)),
        "STUBBORN": find(lambda r: "trap" in cmd(r)),
        "BUILD": find(lambda r: "# build" in cmd(r)),
    }


def setup():
    subprocess.run(["docker", "rm", "-f", CONTAINER], capture_output=True)
    sh("scripts/dev.sh", "cargo", "build", "--release", "-q", cwd=ROOT)
    sh("docker", "run", "-d", "--name", CONTAINER, "--init", "--privileged", "--cgroupns=host",
       "--cap-add", "SYS_NICE", "-v", f"{ROOT}:/work", "-v", "lpm-target:/target",
       "-w", "/tmp", "lpm-dev", "sh", "/work/video/demo-setup.sh", capture_output=True)
    print("demo container up; processes:", pids())


THEME = json.dumps({
    "name": "LPM", "background": "#FFFFFF", "foreground": "#111111", "cursor": "#111111", "selection": "#CCCCCC",
    "black": "#111111", "red": "#111111", "green": "#111111", "yellow": "#111111", "blue": "#111111",
    "magenta": "#111111", "cyan": "#111111", "white": "#BBBBBB", "brightBlack": "#555555", "brightRed": "#111111",
    "brightGreen": "#111111", "brightYellow": "#111111", "brightBlue": "#111111", "brightMagenta": "#111111",
    "brightCyan": "#111111", "brightWhite": "#FFFFFF",
})


def vhs_string(text):
    # vhs Type takes a quoted string; use backticks when the text has quotes.
    if '"' not in text:
        return f'"{text}"'
    if "`" not in text:
        return f"`{text}`"
    raise ValueError(f"can't quote {text!r} for vhs")


def tape_for(group, names, clip):
    lines = [
        f'Output "{clip}"',
        'Set Shell "bash"', 'Set FontFamily "Menlo"', "Set FontSize 28",
        "Set Width 1920", "Set Height 1080", "Set Padding 48", f"Set Framerate {FPS}",
        f"Set TypingSpeed {TYPING_MS}ms", f"Set Theme {THEME}",
        "Hide",
        'Type "docker exec -it -e TERM=xterm-256color -e COLUMNS=120 lpmdemo bash --norc --noprofile"', "Enter",
        "Sleep 2s",
        "Type \"export PS1='$ ' PATH=/target/release:$PATH; cd /tmp; clear\"", "Enter",
        "Sleep 1s", "Show",
    ]
    in_tui = False
    for beat in group:
        used = 0.0
        actions = []
        for kind, value in beat["visuals"]:
            if kind == "run":
                for name, pid in names.items():
                    value = value.replace(name, pid)
                actions.append(("type", value))
                in_tui = in_tui or value.startswith("lpm top")
            elif kind == "type":
                actions.append(("answer", value))
            elif kind == "keys":
                actions.append(("keys", value.split()))
        for action, value in actions:
            if action == "type":
                lines += ["Sleep 500ms", f"Type {vhs_string(value)}", "Sleep 400ms", "Enter"]
                used += 0.9 + len(value) * TYPING_MS / 1000
            elif action == "answer":
                lines += ["Sleep 2.5s", f"Type {vhs_string(value)}", "Enter"]
                used += 2.5
            elif action == "keys":
                # At least one refresh between keys: each key acts on the latest sample.
                gap = max(1.2, (beat["seconds"] - used - 2.0) / max(1, len(value)))
                for key in value:
                    lines.append(f"Sleep {gap:.2f}s")
                    lines.append(KEY_NAMES[key] if key in KEY_NAMES else f"Type {vhs_string(key)}")
                    used += gap
        lines.append(f"Sleep {max(0.6, beat['seconds'] - used):.2f}s")
    if in_tui:
        lines += ["Hide", 'Type "q"']
    return "\n".join(lines) + "\n"


def record():
    beats = parse_script()
    CLIPS.mkdir(parents=True, exist_ok=True)
    slide_png = slide_images()
    names = pids()
    plan = []
    for i, group in enumerate(groups(beats)):
        clip = CLIPS / f"{i:02d}.mp4"
        first = group[0]
        kind, value = first["visuals"][0]
        if kind == "slide":
            sh("ffmpeg", "-y", "-loglevel", "error", "-loop", "1", "-framerate", str(FPS), "-i", str(slide_png[value]),
               "-t", str(first["seconds"]), "-vf", "scale=1920:1080,format=yuv420p", "-c:v", "libx264", str(clip))
        else:
            tape = CLIPS / f"{i:02d}.tape"
            tape.write_text(tape_for(group, names, clip))
            sh("vhs", str(tape), capture_output=True)
        plan.append({"clip": str(clip), "beats": [b["id"] for b in group]})
        print(f"recorded {clip.name}: {', '.join(b['id'] for b in group)}")
    (OUT / "plan.json").write_text(json.dumps(plan, indent=1))


def slide_images():
    png_dir = VIDEO / "slides/png"
    shutil.rmtree(png_dir, ignore_errors=True)
    png_dir.mkdir(parents=True)
    sh("python3", str(VIDEO / "make_slides.py"))
    sh("tectonic", "-X", "compile", "slides.tex", cwd=VIDEO / "slides", capture_output=True)
    sh("pdftoppm", "-scale-to-x", "1920", "-scale-to-y", "1080", "-png", "slides.pdf", "png/s", cwd=VIDEO / "slides")
    from PIL import Image, ImageStat
    pages = [p for p in sorted(png_dir.glob("s-*.png"))
             if ImageStat.Stat(Image.open(p).convert("L")).extrema[0][0] < 250]  # skip blank pages
    names = (VIDEO / "slides/order.txt").read_text().split()
    if len(pages) != len(names):
        raise SystemExit(f"{len(pages)} slide pages for {len(names)} slides")
    return dict(zip(names, pages))


def duration(path):
    out = subprocess.run(["ffprobe", "-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0", path],
                         check=True, capture_output=True, text=True).stdout
    return float(out)


def ass_time(t):
    h, rem = divmod(t, 3600)
    m, s = divmod(rem, 60)
    return f"{int(h)}:{int(m):02d}:{s:05.2f}"


def assemble():
    beats = {b["id"]: b for b in parse_script()}
    plan = json.loads((OUT / "plan.json").read_text())
    concat = OUT / "concat.txt"
    concat.write_text("".join(f"file '{p['clip']}'\n" for p in plan))
    clean = OUT / "clean.mp4"
    sh("ffmpeg", "-y", "-loglevel", "error", "-f", "concat", "-safe", "0", "-i", str(concat),
       "-vf", f"fps={FPS},scale=1920:1080,format=yuv420p", "-c:v", "libx264", "-crf", "20", str(clean))

    # Teleprompter subtitles, timed from each clip's measured length. Long
    # beats are split into chunks of about 22 words, timed by word count.
    events, start = [], 0.0
    for entry in plan:
        length = duration(entry["clip"])
        group = [beats[b] for b in entry["beats"]]
        planned = sum(b["seconds"] for b in group)
        t = start
        for beat in group:
            span = length * beat["seconds"] / planned
            words = beat["text"].split()
            chunks = [words[i:i + 22] for i in range(0, len(words), 22)] or [[]]
            c0 = t
            for chunk in chunks:
                piece = span * max(1, len(chunk)) / max(1, len(words))
                events.append((c0, c0 + piece, f"[{beat['id']}] " + " ".join(chunk)))
                c0 += piece
            t += span
        start += length
    ass = OUT / "teleprompter.ass"
    ass.write_text("""[Script Info]
ScriptType: v4.00+
PlayResX: 1920
PlayResY: 1080
WrapStyle: 0

[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding
Style: Prompt,Helvetica,54,&H00FFFFFF,&H00FFFFFF,&H00000000,&H28000000,0,0,0,0,100,100,0,0,3,18,0,2,120,120,60,1

[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
""" + "".join(f"Dialogue: 0,{ass_time(a)},{ass_time(b)},Prompt,,0,0,0,,{text}\n" for a, b, text in events))
    prompter = OUT / "teleprompter.mp4"
    sh("ffmpeg", "-y", "-loglevel", "error", "-i", str(clean), "-vf", f"ass={ass}",
       "-c:v", "libx264", "-crf", "22", str(prompter))
    print(f"clean.mp4 and teleprompter.mp4: {duration(str(clean)) / 60:.1f} min")


def merge(voice):
    clean, final = OUT / "clean.mp4", OUT / "final.mp4"
    sh("ffmpeg", "-y", "-loglevel", "error", "-i", str(clean), "-i", voice,
       "-map", "0:v", "-map", "1:a", "-c:v", "copy", "-c:a", "aac", "-b:a", "192k", "-af", "loudnorm", str(final))
    print(f"final.mp4: {duration(str(final)) / 60:.1f} min")


if __name__ == "__main__":
    step = sys.argv[1] if len(sys.argv) > 1 else ""
    if step == "setup":
        setup()
    elif step == "record":
        record()
    elif step == "assemble":
        assemble()
    elif step == "merge" and len(sys.argv) > 2:
        merge(sys.argv[2])
    else:
        print(__doc__)
