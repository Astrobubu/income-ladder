"""Audio (system + mic) and screen capture.

System audio uses WASAPI loopback (what the other side says) on every real output device at
once (system.mp3 = the default device, system-2.mp3... = the rest), because a meeting app can play
through a device that is not the Windows default. The mic is a normal WASAPI input. Each track is piped straight into ffmpeg and stored as a small mono
16 kHz mp3, so a long call never builds up a huge wav on the nearly-full C: drive.
"""
import ctypes
import json
import shutil
import subprocess
import threading
import time
from collections import deque
from datetime import datetime
from ctypes import wintypes
from pathlib import Path

import numpy as np
import pyaudiowpatch as pyaudio

CREATE_NO_WINDOW = 0x08000000
OUT_RATE = 16000


def _ffmpeg():
    exe = shutil.which("ffmpeg")
    if not exe:
        raise RuntimeError("ffmpeg not found on PATH")
    return exe


def monitors():
    """Returns [(label, x, y, w, h)] for every monitor, primary first, plus an all-screens entry."""
    try:
        ctypes.windll.shcore.SetProcessDpiAwareness(1)
    except (AttributeError, OSError):
        pass
    rects = []

    def cb(handle, dc, rect, data):
        r = rect.contents
        rects.append((r.left, r.top, r.right - r.left, r.bottom - r.top))
        return 1

    proto = ctypes.WINFUNCTYPE(ctypes.c_int, wintypes.HMONITOR, wintypes.HDC, ctypes.POINTER(wintypes.RECT),
                               wintypes.LPARAM)
    ctypes.windll.user32.EnumDisplayMonitors(0, 0, proto(cb), 0)
    rects.sort(key=lambda r: (r[0], r[1]))
    primary = next((r for r in rects if r[0] == 0 and r[1] == 0), rects[0] if rects else (0, 0, 1920, 1080))
    out = [("Primary screen", *primary)]
    n = 1
    for r in rects:
        if r != primary:
            n += 1
            out.append((f"Screen {n} ({r[2]}x{r[3]})", *r))
    u = ctypes.windll.user32
    out.append(("All screens", u.GetSystemMetrics(76), u.GetSystemMetrics(77), u.GetSystemMetrics(78),
                u.GetSystemMetrics(79)))
    return out


LOUD = 0.0025          # block level that counts as sound; an idle mic measures about 0.001
SOUND_SECONDS = 10     # a quiet stretch may still hold this many seconds of bumps and pings


class Activity:
    """Remembers which seconds had sound, to tell when a call has gone quiet."""

    def __init__(self, now=None):
        self.t0 = time.monotonic() if now is None else now
        self.seconds = deque()
        self.lock = threading.Lock()

    def add(self, samples, now=None):
        # std, not peak: some mics sit at a constant offset that is not sound
        if samples.size and float(samples.std()) / 32768.0 > LOUD:
            sec = int(time.monotonic() if now is None else now)
            with self.lock:
                if not self.seconds or self.seconds[-1] < sec:
                    self.seconds.append(sec)

    def quiet_for(self, seconds, now=None):
        """True when the last `seconds` held almost no sound (never before that much time has passed)."""
        now = time.monotonic() if now is None else now
        with self.lock:
            while self.seconds and self.seconds[0] < now - seconds:
                self.seconds.popleft()
            return now - self.t0 >= seconds and len(self.seconds) < SOUND_SECONDS


class TrackWriter:
    """Pipes raw PCM into ffmpeg and pads silence so the track keeps wall-clock time.

    WASAPI loopback delivers nothing while the PC is silent, which would make the
    two tracks drift apart. A timer pads zeros whenever the stream falls behind.
    """

    def __init__(self, path, rate, channels, activity=None):
        self.path = path
        self.activity = activity
        self.rate = rate
        self.channels = channels
        self.bytes_per_frame = 2 * channels
        self.lock = threading.Lock()
        self.written = 0
        self.t0 = time.monotonic()
        self.peak = 0.0
        self._stop = threading.Event()
        self.proc = subprocess.Popen(
            [_ffmpeg(), "-y", "-loglevel", "error", "-f", "s16le", "-ar", str(rate), "-ac", str(channels),
             "-i", "pipe:0", "-ac", "1", "-ar", str(OUT_RATE), "-c:a", "libmp3lame", "-b:a", "48k", str(path)],
            stdin=subprocess.PIPE, creationflags=CREATE_NO_WINDOW)
        self.padder = threading.Thread(target=self._pad_loop, daemon=True)
        self.padder.start()

    def _expected(self):
        return int((time.monotonic() - self.t0) * self.rate)

    def write(self, data):
        if not data:
            return
        samples = np.frombuffer(data, dtype=np.int16)
        if samples.size:
            self.peak = float(np.abs(samples).max()) / 32768.0
            if self.activity:
                self.activity.add(samples[::self.channels])
        with self.lock:
            self._feed(data)

    def _feed(self, data):
        try:
            self.proc.stdin.write(data)
            self.written += len(data) // self.bytes_per_frame
        except (OSError, ValueError):
            pass

    def _pad_loop(self):
        while not self._stop.wait(0.5):
            with self.lock:
                behind = self._expected() - self.written
                if behind > self.rate * 0.6:
                    self.peak = 0.0
                    self._feed(b"\x00" * (behind * self.bytes_per_frame))

    def close(self):
        self._stop.set()
        self.padder.join(timeout=2)
        with self.lock:
            behind = self._expected() - self.written
            if behind > 0:
                self._feed(b"\x00" * (behind * self.bytes_per_frame))
            try:
                self.proc.stdin.close()
            except OSError:
                pass
        self.proc.wait(timeout=30)


def list_devices():
    """Returns (mic names, output names) for the settings dialog."""
    pa = pyaudio.PyAudio()
    try:
        host = pa.get_host_api_info_by_type(pyaudio.paWASAPI)
        mics, outs = [], []
        for i in range(pa.get_device_count()):
            d = pa.get_device_info_by_index(i)
            if d["hostApi"] != host["index"]:
                continue
            if d.get("isLoopbackDevice"):
                outs.append(d["name"].replace(" [Loopback]", ""))
            elif d["maxInputChannels"] > 0:
                mics.append(d["name"])
        return mics, outs
    finally:
        pa.terminate()


def screen_root(cfg):
    """(folder for screen videos, warning or None). Falls back beside the audio when its drive is missing."""
    root = Path(cfg["video_root"])
    try:
        root.mkdir(parents=True, exist_ok=True)
        return root, None
    except OSError:
        fallback = Path(cfg["audio_root"]) / "Screens"
        fallback.mkdir(parents=True, exist_ok=True)
        return fallback, f"{root} is not available, so the screen video is saved in {fallback}"


class Session:
    """One recording: audio always, screen optionally."""

    def __init__(self, cfg, mode="audio", label=""):
        self.cfg = cfg
        self.mode = mode
        self.label = label
        self.started = datetime.now()
        stamp = self.started.strftime("%Y-%m-%d %H-%M")
        name = f"{stamp} {label}".strip() if label else stamp
        self.dir = Path(cfg["audio_root"]) / name
        n = 2
        while self.dir.exists():
            self.dir = Path(cfg["audio_root"]) / f"{name} ({n})"
            n += 1
        self.dir.mkdir(parents=True)
        self.pa = pyaudio.PyAudio()
        self.streams = []
        self.sys_writer = None   # the default device's track
        self.sys_writers = []
        self.mic_writer = None
        self.screen_proc = None
        self.screen_path = None
        self.warnings = []
        self._t0 = time.monotonic()
        self.activity = Activity()
        self._start_audio()
        if mode == "screen":
            self._start_screen()
        self._write_meta(status="recording")

    # -- audio ---------------------------------------------------------
    def _open(self, dev, writer_name, path):
        rate = int(dev["defaultSampleRate"])
        channels = max(1, int(dev["maxInputChannels"]))
        writer = TrackWriter(path, rate, channels, self.activity)

        def cb(in_data, frame_count, time_info, status):
            writer.write(in_data)
            return (None, pyaudio.paContinue)

        stream = self.pa.open(format=pyaudio.paInt16, channels=channels, rate=rate, input=True,
                              input_device_index=dev["index"], frames_per_buffer=1024, stream_callback=cb)
        self.streams.append(stream)
        setattr(self, writer_name, writer)

    def _find_loopbacks(self, host):
        """Loopbacks to record, default output first. output_device in config pins it to one."""
        want = self.cfg.get("output_device")
        skip = [s.lower() for s in self.cfg.get("ignore_output_devices", [])]
        loopbacks = [lb for lb in self.pa.get_loopback_device_info_generator()
                     if not any(k in lb["name"].lower() for k in skip)]
        if want:
            return [lb for lb in loopbacks if want in lb["name"]][:1]
        speakers = self.pa.get_device_info_by_index(host["defaultOutputDevice"])
        default = speakers if speakers.get("isLoopbackDevice") else \
            next((lb for lb in loopbacks if speakers["name"] in lb["name"]), None)
        if default and default["index"] not in [lb["index"] for lb in loopbacks]:
            loopbacks.insert(0, default)
        loopbacks.sort(key=lambda lb: 0 if default and lb["index"] == default["index"] else 1)
        return loopbacks

    def _find_mic(self, host):
        want = self.cfg.get("mic_device")
        if want:
            for i in range(self.pa.get_device_count()):
                d = self.pa.get_device_info_by_index(i)
                if d["hostApi"] == host["index"] and d["maxInputChannels"] > 0 and not d.get("isLoopbackDevice") \
                        and want in d["name"]:
                    return d
        return self.pa.get_device_info_by_index(host["defaultInputDevice"])

    def _start_audio(self):
        host = self.pa.get_host_api_info_by_type(pyaudio.paWASAPI)
        try:
            loopbacks = self._find_loopbacks(host)
            if not loopbacks:
                raise RuntimeError("no loopback device")
        except Exception as e:  # noqa: BLE001 - keep recording the other track
            loopbacks = []
            self.warnings.append(f"System audio not captured: {e}")
        for n, lb in enumerate(loopbacks, 1):
            try:
                self._open(lb, "sys_writer", self.dir / ("system.mp3" if n == 1 else f"system-{n}.mp3"))
                self.sys_writers.append(self.sys_writer)
            except Exception as e:  # noqa: BLE001 - one bad device must not stop the others
                self.warnings.append(f"System audio from {lb['name']} not captured: {e}")
        self.sys_writer = self.sys_writers[0] if self.sys_writers else None
        try:
            self._open(self._find_mic(host), "mic_writer", self.dir / "mic.mp3")
        except Exception as e:  # noqa: BLE001
            self.warnings.append(f"Microphone not captured: {e}")
        if not self.sys_writer and not self.mic_writer:
            self.pa.terminate()
            raise RuntimeError("; ".join(self.warnings) or "no audio device available")

    def levels(self):
        return (max((w.peak for w in self.sys_writers), default=0.0),
                self.mic_writer.peak if self.mic_writer else 0.0)

    # -- screen --------------------------------------------------------
    def _start_screen(self):
        root, warning = screen_root(self.cfg)
        if warning:
            self.warnings.append(warning)
        free_gb = shutil.disk_usage(root).free / 1e9
        if free_gb < self.cfg["min_free_gb_for_screen"]:
            self.warnings.append(f"Screen not recorded: only {free_gb:.1f} GB free in {root}")
            return
        self.screen_path = root / f"{self.dir.name}.mkv"
        mons = monitors()
        want = self.cfg.get("screen_monitor") or mons[0][0]
        _, x, y, w, h = next((m for m in mons if m[0] == want), mons[0])
        self.screen_proc = subprocess.Popen(
            [_ffmpeg(), "-y", "-loglevel", "error", "-f", "gdigrab", "-framerate", str(self.cfg["screen_fps"]),
             "-draw_mouse", "1", "-offset_x", str(x), "-offset_y", str(y), "-video_size", f"{w}x{h}", "-i", "desktop", "-vf", "scale='min(1920,iw)':-2", "-c:v", "libx264",
             "-preset", "veryfast", "-crf", "30", "-pix_fmt", "yuv420p", str(self.screen_path)],
            stdin=subprocess.PIPE, creationflags=CREATE_NO_WINDOW)

    # -- lifecycle -----------------------------------------------------
    def elapsed(self):
        return time.monotonic() - self._t0

    def stop(self):
        for s in self.streams:
            try:
                s.stop_stream()
                s.close()
            except OSError:
                pass
        for w in [*self.sys_writers, self.mic_writer]:
            if w:
                w.close()
        self.pa.terminate()
        if self.screen_proc:
            try:
                self.screen_proc.stdin.write(b"q")
                self.screen_proc.stdin.flush()
            except OSError:
                pass
            try:
                self.screen_proc.wait(timeout=30)
            except subprocess.TimeoutExpired:
                self.screen_proc.kill()
        self.duration = self.elapsed()
        self._write_meta(status="recorded")
        return self.dir

    def _write_meta(self, **extra):
        path = self.dir / "meta.json"
        try:
            meta = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            meta = {}
        meta.update({
            "started": self.started.isoformat(timespec="seconds"),
            "mode": self.mode,
            "label": self.label,
            "screen_file": str(self.screen_path) if self.screen_path else None,
            "warnings": self.warnings,
        })
        if hasattr(self, "duration"):
            meta["duration_s"] = round(self.duration)
        meta.update(extra)
        path.write_text(json.dumps(meta, indent=2), encoding="utf-8")
