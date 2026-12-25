"""After a recording: mix the tracks, transcribe in chunks, summarize.

Transcription goes to OpenAI (gpt-transcribe, $0.0045/min) by default, or local whisper.cpp when
transcribe_backend is "local". It is chunked so the language is detected per 4 minutes (Arabic/English
mixes), long files don't lose text, and progress can be shown.
Then one LLM call (OpenRouter, a cheap DeepSeek model; `claude -p` as fallback) reads the transcript and
writes the context, the people, the summary and a title, and the meeting folder is renamed after the title.
"""
import json
import os
import re
import shutil
import subprocess
import tempfile
import urllib.request
from pathlib import Path

CREATE_NO_WINDOW = 0x08000000
CHUNK_SECONDS = 240

SUMMARY_PROMPT = """You are analysing a business meeting from an automatic transcript. The transcript was made by speech recognition from a recording that mixes both sides of a call, so it has no speaker labels, may mix Arabic and English, and may contain mistakes (names especially are often misspelled). Do not invent anything that is not in it. If something is unclear, say so.

The person who made the recording is {user}. Background: {context}

You are given the app the call was on, the date and the length.

Reply with one JSON object and nothing else (no code fence), with exactly two keys:

"title": 3 to 7 words naming what the meeting was about and the other party if known, like "Web app proposal with Sam". No date, no quotes, no slashes or colons.

"notes": markdown with exactly these sections:

## Context
2-3 sentences: what kind of meeting this was (client call, internal, casual chat), which project or business it is about, and the situation behind it.

## People
A bullet per person who speaks or is discussed: name as spoken (add "(spelling unsure)" when it looks like a mistranscription), their role or company if said, and what they want or own. First bullet is {user}. Say "unnamed" instead of guessing. Do not attribute lines to a speaker unless the transcript makes it clear.

## Summary
3-5 sentences: what it was about and what was agreed.

## Tasks and asks
A bullet per item: what, who owns it (if said), deadline (if said). Separate what {user} must do from what others asked of them or promised.

## Decisions

## Open questions and follow-ups

Leave a section out only if it has nothing. Keep names, numbers, prices and dates exactly as spoken."""


def _run(args):
    """Run a tool; on failure raise its own last message, not the whole command line."""
    r = subprocess.run(args, creationflags=CREATE_NO_WINDOW, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    if r.returncode == 0:
        return
    name = Path(args[0]).stem
    lines = (r.stderr or b"").decode("utf-8", "replace").strip().splitlines()
    if lines:
        raise RuntimeError(f"{name}: {lines[-1].strip()[:200]}")
    raise RuntimeError(f"{name} was stopped before it finished (code {r.returncode})")


def _ffmpeg():
    exe = shutil.which("ffmpeg")
    if not exe:
        raise RuntimeError("ffmpeg not found on PATH")
    return exe


# per track, before mixing: cut rumble, then even out the level so a quiet mic or far voice
# is as loud as the rest (the raw tracks stay untouched)
NORMALIZE = "highpass=f=70,dynaudnorm=f=250:g=15:p=0.9:m=30"


def mix(folder: Path) -> Path:
    names = ["system.mp3", *sorted(p.name for p in folder.glob("system-*.mp3")), "mic.mp3"]
    tracks = [folder / n for n in names if (folder / n).exists() and (folder / n).stat().st_size > 0]
    out = folder / "meeting.mp3"
    if not tracks:
        raise RuntimeError("no audio tracks to mix")
    inputs = []
    for t in tracks:
        inputs += ["-i", str(t)]
    graph = "".join(f"[{i}:a]aformat=channel_layouts=mono,{NORMALIZE}[n{i}];" for i in range(len(tracks)))
    graph += "".join(f"[n{i}]" for i in range(len(tracks)))
    graph += f"amix=inputs={len(tracks)}:duration=longest:normalize=0,alimiter=limit=0.95"
    _run([_ffmpeg(), "-y", "-loglevel", "error", *inputs, "-filter_complex", graph,
          "-ac", "1", "-ar", "16000", "-c:a", "libmp3lame", "-b:a", "48k", str(out)])
    return out


def attach_screen(folder: Path, mixed: Path, screen_file) -> Path | None:
    """Mux the screen video and the mixed audio into one mp4 next to the video."""
    if not screen_file:
        return None
    video = Path(screen_file)
    if not video.exists() or video.stat().st_size == 0:
        return None
    out = video.with_suffix(".mp4")
    _run([_ffmpeg(), "-y", "-loglevel", "error", "-i", str(video), "-i", str(mixed), "-map", "0:v", "-map", "1:a",
          "-c:v", "copy", "-c:a", "aac", "-b:a", "96k", "-shortest", str(out)])
    video.unlink()
    return out


def _whisper_paths(cfg: dict):
    base = Path(cfg["whisper_dir"])
    exe = base / "bin" / "Release" / "whisper-cli.exe"
    model = base / cfg["whisper_model"]
    vad = base / cfg["whisper_vad_model"]
    for p in (exe, model):
        if not p.exists():
            raise RuntimeError(f"Local Whisper not found: {p}. Set whisper_dir in config.json. Audio is saved.")
    return exe, model, (vad if vad.exists() else None)


def _transcribe_local(folder: Path, mixed: Path, cfg: dict, on_progress=lambda s: None) -> str:
    exe, model, vad = _whisper_paths(cfg)
    env = dict(os.environ)
    if Path(cfg["whisper_cublas_dir"]).is_dir():
        env["PATH"] = cfg["whisper_cublas_dir"] + os.pathsep + env.get("PATH", "")
    chunk_dir = folder / "_chunks"
    chunk_dir.mkdir(exist_ok=True)
    try:
        _run([_ffmpeg(), "-y", "-loglevel", "error", "-i", str(mixed), "-ac", "1", "-ar", "16000",
              "-f", "segment", "-segment_time", str(CHUNK_SECONDS), str(chunk_dir / "c%03d.wav")])
        chunks = sorted(chunk_dir.glob("c*.wav"))
        parts = []
        for i, c in enumerate(chunks):
            on_progress(f"Transcribing {i + 1}/{len(chunks)}")
            out = c.with_suffix("")
            args = [str(exe), "-m", str(model), "-f", str(c), "-l", cfg["whisper_language"],
                    "-nt", "-np", "-otxt", "-of", str(out)]
            if vad:
                args += ["--vad", "-vm", str(vad)]
            r = subprocess.run(args, env=env, creationflags=CREATE_NO_WINDOW, timeout=1800,
                               stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
            if r.returncode != 0:
                tail = r.stderr.decode("utf-8", "replace").strip().splitlines()[-3:]
                raise RuntimeError(f"whisper-cli failed ({r.returncode}): {' | '.join(tail)}")
            txt = out.with_suffix(".txt")
            text = " ".join(txt.read_text(encoding="utf-8").split()) if txt.exists() else ""
            if text:
                start = i * CHUNK_SECONDS
                parts.append(f"[{start // 60:02d}:{start % 60:02d}] {text}")
        return "\n\n".join(parts)
    finally:
        shutil.rmtree(chunk_dir, ignore_errors=True)


def _transcribe_openai(folder: Path, mixed: Path, cfg: dict, on_progress=lambda s: None) -> str:
    """OpenAI speech-to-text, one request per 4-minute mp3 chunk (whole long files lose text)."""
    from openai import OpenAI
    key = _user_env("OPENAI_API_KEY")
    if not key:
        raise RuntimeError("OPENAI_API_KEY is not set, so nothing was transcribed. Audio is saved.")
    client = OpenAI(api_key=key, timeout=300, max_retries=3)
    hint = cfg.get("openai_transcribe_prompt") or ""
    chunk_dir = folder / "_chunks"
    chunk_dir.mkdir(exist_ok=True)
    try:
        _run([_ffmpeg(), "-y", "-loglevel", "error", "-i", str(mixed), "-ac", "1", "-ar", "16000",
              "-f", "segment", "-segment_time", str(CHUNK_SECONDS), "-c:a", "libmp3lame", "-b:a", "48k",
              str(chunk_dir / "c%03d.mp3")])
        chunks = sorted(chunk_dir.glob("c*.mp3"))
        parts = []
        for i, c in enumerate(chunks):
            on_progress(f"Transcribing {i + 1}/{len(chunks)}")
            kw = {"prompt": hint} if hint else {}
            with open(c, "rb") as f:
                text = client.audio.transcriptions.create(model=cfg["openai_transcribe_model"], file=f, **kw).text
            text = " ".join(text.split())
            if text:
                start = i * CHUNK_SECONDS
                parts.append(f"[{start // 60:02d}:{start % 60:02d}] {text}")
        return "\n\n".join(parts)
    finally:
        shutil.rmtree(chunk_dir, ignore_errors=True)


def transcribe(folder: Path, mixed: Path, cfg: dict, on_progress=lambda s: None) -> str:
    if cfg.get("transcribe_backend", "openai") == "local":
        return _transcribe_local(folder, mixed, cfg, on_progress)
    return _transcribe_openai(folder, mixed, cfg, on_progress)


def _user_env(name):
    """Environment value, falling back to the user's registry env for a process started before it was set."""
    v = os.environ.get(name)
    if v:
        return v
    try:
        import winreg
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, "Environment") as k:
            return winreg.QueryValueEx(k, name)[0]
    except OSError:
        return None


def _ask_openrouter(system: str, user: str, cfg: dict) -> str:
    key = _user_env("OPENROUTER_API_KEY")
    if not key:
        raise RuntimeError("OPENROUTER_API_KEY is not set")
    body = json.dumps({"model": cfg["openrouter_model"], "temperature": 0.2,
                       "response_format": {"type": "json_object"},
                       "messages": [{"role": "system", "content": system}, {"role": "user", "content": user}]})
    req = urllib.request.Request("https://openrouter.ai/api/v1/chat/completions", body.encode("utf-8"),
                                 {"Authorization": f"Bearer {key}", "Content-Type": "application/json"})
    with urllib.request.urlopen(req, timeout=600) as r:
        data = json.load(r)
    return data["choices"][0]["message"]["content"]


def _ask_claude(system: str, user: str, cfg: dict) -> str:
    """Headless Claude Code on the user's login; run from a scratch dir with no tools."""
    exe = shutil.which("claude")
    if not exe:
        raise RuntimeError("claude CLI not found on PATH")
    with tempfile.TemporaryDirectory() as scratch:
        r = subprocess.run([exe, "-p", "--model", cfg["claude_model"], "--tools", "", "--system-prompt", system],
                           input=user.encode("utf-8"), cwd=scratch, timeout=900,
                           creationflags=CREATE_NO_WINDOW, capture_output=True)
    out = r.stdout.decode("utf-8", "replace").strip()
    if r.returncode != 0 or not out:
        raise RuntimeError((r.stderr.decode("utf-8", "replace").strip() or out or "empty reply")[:300])
    return out


def _parse_reply(text: str):
    text = re.sub(r"^```(?:json)?\s*|\s*```$", "", text.strip())
    try:
        d = json.loads(text)
    except ValueError:
        d = json.loads(text[text.index("{"):text.rindex("}") + 1])
    return str(d.get("title", "")).strip(), str(d["notes"]).strip()


def analyze(transcript: str, meta: dict, cfg: dict):
    """(title, notes markdown). OpenRouter first, headless Claude if that fails."""
    system = SUMMARY_PROMPT.replace("{user}", cfg["user_name"]).replace("{context}", cfg["user_context"])
    when = (meta.get("started") or "").replace("T", " ")[:16]
    mins = round(meta.get("duration_s", 0) / 60)
    hint = f"\nNotes from {cfg['user_name']} about this call (trust these over the transcript): {meta['hint']}" \
        if meta.get("hint") else ""
    user = f"App: {meta.get('label') or 'unknown'}. Date: {when}. Length: {mins} min.{hint}\n\n{transcript}"
    askers = [_ask_claude] if cfg.get("summary_backend") == "claude" else [_ask_openrouter, _ask_claude]
    errors = []
    for ask in askers:
        try:
            return _parse_reply(ask(system, user, cfg))
        except Exception as e:  # noqa: BLE001 - try the next backend
            errors.append(f"{ask.__name__[5:]}: {e}")
    raise RuntimeError("; ".join(errors)[:400])


def _safe_title(title: str) -> str:
    t = re.sub(r'[<>:"/\\|?*\x00-\x1f]', " ", title)
    return re.sub(r"\s+", " ", t).strip(" .")[:70]


def rename_meeting(folder: Path, title: str) -> Path:
    """Rename the folder to '<date> <time> <title>' (and its screen video to match). Returns the new folder."""
    title = _safe_title(title)
    m = re.match(r"\d{4}-\d{2}-\d{2}( \d{2}-\d{2})?", folder.name)
    if not title or not m:
        return folder
    base = f"{m.group(0)} {title}"
    new = folder.with_name(base)
    n = 2
    while new.exists() and new != folder:
        new = folder.with_name(f"{base} ({n})")
        n += 1
    if new == folder:
        return folder
    meta = json.loads((folder / "meta.json").read_text(encoding="utf-8"))
    screen = meta.get("screen_file")
    if screen and Path(screen).exists():
        sp = Path(screen)
        target = sp.with_name(new.name + sp.suffix)
        if not target.exists():
            sp.rename(target)
            _set_status(folder, screen_file=str(target))
    folder.rename(new)
    return new


def name_and_summarize(folder: Path, text: str, cfg: dict) -> Path:
    """Write summary.md, store the title in meta.json and rename the folder. The transcript is never at risk."""
    meta = json.loads((folder / "meta.json").read_text(encoding="utf-8"))
    try:
        title, notes = analyze(text, meta, cfg)
    except Exception as e:  # noqa: BLE001 - the transcript is the valuable part; keep it
        _set_status(folder, status="done", note=f"Summary failed: {e}")
        return folder
    (folder / "summary.md").write_text(notes + "\n", encoding="utf-8")
    _set_status(folder, status="done", title=title or None)
    try:
        return rename_meeting(folder, title)
    except OSError as e:  # folder open in Explorer etc.; the title is still in meta.json
        _set_status(folder, note=f"Could not rename folder: {e}")
        return folder


def _set_status(folder: Path, **kw):
    path = folder / "meta.json"
    try:
        meta = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        meta = {}
    meta.update(kw)
    meta = {k: v for k, v in meta.items() if v is not None}  # None clears a key
    path.write_text(json.dumps(meta, indent=2), encoding="utf-8")


def process(folder: Path, cfg: dict, on_progress=lambda s: None):
    """Full pipeline. Safe to re-run; the raw tracks are never deleted."""
    folder = Path(folder)
    meta = json.loads((folder / "meta.json").read_text(encoding="utf-8"))
    try:
        _set_status(folder, status="processing", note=None, error=None)
        on_progress("Mixing audio")
        mixed = mix(folder)
        screen = attach_screen(folder, mixed, meta.get("screen_file"))
        if screen:
            _set_status(folder, screen_file=str(screen))
        text = transcribe(folder, mixed, cfg, on_progress)
        (folder / "transcript.md").write_text(f"# Transcript\n\n{text}\n", encoding="utf-8")
        if not text:
            _set_status(folder, status="done", note="No speech detected")
            return folder
        if cfg.get("summary_backend") == "none":
            _set_status(folder, status="done", note="Transcript only")
            return folder
        on_progress("Summarizing")
        return name_and_summarize(folder, text, cfg)
    except Exception as e:  # noqa: BLE001 - report to the UI, keep the audio
        if folder.exists():  # it may have been deleted while processing
            _set_status(folder, status="error", error=str(e))
        raise
