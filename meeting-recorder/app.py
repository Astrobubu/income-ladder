import ctypes
import json
import os
import socket
import sys
import threading
import time
import tkinter as tk
import winreg
from pathlib import Path
from tkinter import filedialog, messagebox, ttk

import pystray
from PIL import Image, ImageDraw

import api
import config
import detector
import pipeline
import recorder
import trash

APP_NAME = "MeetingRecorder"
START_DELAY = 4      # seconds a call must hold the mic before auto-recording
STOP_DELAY = 25      # seconds without a call before an auto recording stops
LOCK_PORT = 47653

STATUS_TEXT = {"recording": "recording...", "recorded": "saved", "processing": "processing...",
               "done": "done", "error": "error"}


def fmt_time(seconds):
    seconds = int(seconds)
    h, rem = divmod(seconds, 3600)
    m, s = divmod(rem, 60)
    return f"{h:d}:{m:02d}:{s:02d}" if h else f"{m:02d}:{s:02d}"


def make_icon(color):
    img = Image.new("RGBA", (64, 64), (0, 0, 0, 0))
    ImageDraw.Draw(img).ellipse((8, 8, 56, 56), fill=color)
    return img


def set_autostart(enabled):
    exe = Path(sys.executable)
    pyw = exe.with_name("pythonw.exe") if exe.name.lower() == "python.exe" else exe
    cmd = f'"{pyw}" "{Path(__file__).with_name("run.pyw")}" --tray'
    with winreg.OpenKey(winreg.HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Run", 0,
                        winreg.KEY_SET_VALUE) as key:
        if enabled:
            winreg.SetValueEx(key, APP_NAME, 0, winreg.REG_SZ, cmd)
        else:
            try:
                winreg.DeleteValue(key, APP_NAME)
            except OSError:
                pass


class App:
    def __init__(self, root, start_hidden=False, dashboard=False):
        self.root = root
        self.dashboard = dashboard
        self.tray = None
        self.api = None
        self.warning = None
        self._snap_lock = threading.Lock()
        self._snap = {}
        self.cfg = config.load()
        self.session = None
        self.auto_started = False
        self.call_since = None
        self.gone_since = None
        self.detected = ([], set())   # (meetings, apps holding the mic) from detector.detect
        self.keep = set()       # apps that started the auto recording; it lasts while one still holds the mic
        self.suppress_auto = False   # after a discard, no auto-record until the meeting is gone
        self.processing = set()  # folders being saved or processed
        self.busy = 0           # recordings being processed
        self.progress = ""
        self._stopping = False

        root.title("Meeting Recorder")
        root.geometry("420x560")
        root.minsize(380, 480)
        root.protocol("WM_DELETE_WINDOW", self.hide)
        self._build()
        if not dashboard:
            self._start_tray()
        threading.Thread(target=self._poll_mic, daemon=True).start()
        self.tick()
        self.refresh_list()
        try:
            self.api = api.serve(self, self.cfg["api_port"])
        except OSError as e:
            self.warning = f"API not started: {e}"
        if start_hidden or dashboard:
            root.withdraw()

    # ---- UI -----------------------------------------------------------
    def _build(self):
        pad = {"padx": 14}
        top = ttk.Frame(self.root)
        top.pack(fill="x", pady=(14, 4), **pad)
        self.status = ttk.Label(top, text="Idle", font=("Segoe UI", 16, "bold"))
        self.status.pack(side="left")
        self.timer = ttk.Label(top, text="", font=("Segoe UI", 16))
        self.timer.pack(side="right")

        self.detail = ttk.Label(self.root, text="", foreground="#666")
        self.detail.pack(anchor="w", **pad)

        meters = ttk.Frame(self.root)
        meters.pack(fill="x", pady=(8, 4), **pad)
        self.bars = {}
        for i, (key, label) in enumerate((("sys", "Them"), ("mic", "You"))):
            ttk.Label(meters, text=label, width=5).grid(row=i, column=0, sticky="w")
            bar = ttk.Progressbar(meters, maximum=100)
            bar.grid(row=i, column=1, sticky="ew", pady=2)
            self.bars[key] = bar
        meters.columnconfigure(1, weight=1)

        btns = ttk.Frame(self.root)
        btns.pack(fill="x", pady=8, **pad)
        self.btn_audio = ttk.Button(btns, text="Record audio", command=lambda: self.start("audio"))
        self.btn_screen = ttk.Button(btns, text="Record screen + audio", command=lambda: self.start("screen"))
        self.btn_stop = ttk.Button(btns, text="Stop", command=self.stop)
        for b in (self.btn_audio, self.btn_screen, self.btn_stop):
            b.pack(side="left", expand=True, fill="x", padx=2)

        screen_row = ttk.Frame(self.root)
        screen_row.pack(fill="x", **pad)
        ttk.Label(screen_row, text="Screen to record").pack(side="left")
        labels = [m[0] for m in recorder.monitors()]
        self.screen_var = tk.StringVar(value=self.cfg.get("screen_monitor") if self.cfg.get("screen_monitor") in labels
                                       else labels[0])
        box = ttk.Combobox(screen_row, textvariable=self.screen_var, values=labels, state="readonly", width=24)
        box.pack(side="left", padx=8)
        box.bind("<<ComboboxSelected>>", lambda e: self._save_screen())

        self.auto_var = tk.BooleanVar(value=self.cfg["auto_record"])
        ttk.Checkbutton(self.root, text="Auto-record audio when a meeting starts (Teams, Zoom, Meet...)",
                        variable=self.auto_var, command=self._save_auto).pack(anchor="w", pady=(8, 0), **pad)
        self.call_label = ttk.Label(self.root, text="", foreground="#666")
        self.call_label.pack(anchor="w", **pad)

        ttk.Separator(self.root).pack(fill="x", pady=8, **pad)
        ttk.Label(self.root, text="Recent meetings", font=("Segoe UI", 10, "bold")).pack(anchor="w", **pad)
        frame = ttk.Frame(self.root)
        frame.pack(fill="both", expand=True, pady=4, **pad)
        self.tree = ttk.Treeview(frame, columns=("when", "len", "status"), show="headings", height=8,
                                 selectmode="browse")
        for col, text, w in (("when", "When", 170), ("len", "Length", 70), ("status", "Status", 110)):
            self.tree.heading(col, text=text)
            self.tree.column(col, width=w, anchor="w")
        self.tree.pack(side="left", fill="both", expand=True)
        sb = ttk.Scrollbar(frame, command=self.tree.yview)
        sb.pack(side="right", fill="y")
        self.tree.configure(yscrollcommand=sb.set)
        self.tree.bind("<Double-1>", lambda e: self.view_notes())

        row = ttk.Frame(self.root)
        row.pack(fill="x", pady=(0, 12), **pad)
        for text, cmd in (("Summary", self.view_notes), ("Folder", self.open_folder),
                          ("Re-process", self.reprocess), ("Delete", self.delete_selected),
                          ("Settings", self.settings)):
            ttk.Button(row, text=text, command=cmd).pack(side="left", expand=True, fill="x", padx=2)
        self._sync_buttons()

    def _save_screen(self):
        self.cfg["screen_monitor"] = self.screen_var.get()
        config.save(self.cfg)

    def _save_auto(self):
        self.cfg["auto_record"] = self.auto_var.get()
        config.save(self.cfg)

    def _sync_buttons(self):
        rec = self.session is not None
        busy_stop = self._stopping
        self.btn_audio.state(["disabled"] if rec or busy_stop else ["!disabled"])
        self.btn_screen.state(["disabled"] if rec or busy_stop else ["!disabled"])
        self.btn_stop.state(["!disabled"] if rec and not busy_stop else ["disabled"])

    # ---- tray ---------------------------------------------------------
    def _start_tray(self):
        menu = pystray.Menu(
            pystray.MenuItem("Show window", lambda: self.root.after(0, self.show), default=True),
            pystray.MenuItem("Record audio", lambda: self.root.after(0, lambda: self.start("audio"))),
            pystray.MenuItem("Stop recording", lambda: self.root.after(0, self.stop)),
            pystray.MenuItem("Quit", lambda: self.root.after(0, self.quit)))
        self.tray = pystray.Icon(APP_NAME, make_icon("#888888"), "Meeting Recorder", menu)
        self.tray.run_detached()

    def show(self):
        self.root.deiconify()
        self.root.lift()
        self.root.focus_force()

    def hide(self):
        self.root.withdraw()

    def quit(self):
        if self.session and not messagebox.askyesno("Quit", "A recording is running. Stop it, save it and quit?"):
            return
        if self.session:
            self._finish(wait=True)
        if self.tray:
            self.tray.stop()
        if self.api:
            self.api.shutdown()
        self.root.destroy()

    # ---- recording ----------------------------------------------------
    def _set_tray_icon(self, color):
        if self.tray:
            self.tray.icon = make_icon(color)

    def start(self, mode, label="", auto=False, quiet=False):
        """Start a recording; returns an error string, or None on success. quiet = no message box."""
        if self.session or self._stopping:
            return "Already recording" if self.session else "Still saving the last recording"
        try:
            self.cfg = config.load()
            self.session = recorder.Session(self.cfg, mode=mode, label=label)
        except Exception as e:  # noqa: BLE001
            self.session = None
            self.warning = f"Could not start recording: {e}"
            if not (quiet or self.dashboard):
                messagebox.showerror("Could not start recording", str(e))
            return str(e) or repr(e)
        self.auto_started = auto
        self.warning = " | ".join(self.session.warnings) or None
        if self.session.warnings:
            self.detail.config(text=" | ".join(self.session.warnings), foreground="#b00020")
        self._set_tray_icon("#d32f2f")
        self._sync_buttons()

    def stop(self):
        if self.session and not self._stopping:
            # a stopped meeting stays stopped: no auto-record again until that call is over
            self.suppress_auto = True
            self._finish()

    def discard(self):
        """Stop the running recording and move it to the Recycle Bin, without processing it."""
        self.suppress_auto = True
        self._finish(discard=True)

    def _finish(self, wait=False, discard=False):
        session, self.session = self.session, None
        self._stopping = True
        self.processing.add(self._key(session.dir))
        self._sync_buttons()
        self._set_tray_icon("#888888")

        def work():
            try:
                folder = session.stop()
                if discard:
                    self.warning = self.delete_meeting(folder, force=True) or self.warning
                elif self.cfg["auto_process"]:
                    self.busy += 1
                    try:
                        self._process(folder)
                    finally:
                        self.busy -= 1
            finally:
                self.processing.discard(self._key(session.dir))
                self._stopping = False

        t = threading.Thread(target=work, daemon=wait is False)
        t.start()
        if wait:
            t.join()

    failure = None  # (folder, message) of the last failed processing

    def _process(self, folder):
        """Run the pipeline and show a failure until it is fixed, or its meeting is deleted."""
        try:
            pipeline.process(folder, self.cfg, self._set_progress)
        except Exception as e:  # noqa: BLE001
            self.progress = self.warning = f"Processing failed: {e}"
            self.failure = (Path(folder), self.warning)
        else:
            if self.failure and self.failure[0] == Path(folder):
                self._clear_failure()

    def _clear_failure(self):
        message = self.failure[1]
        self.failure = None
        if self.warning == message:
            self.warning = None
        if self.progress == message:
            self.progress = ""

    def _drop_stale_failure(self):
        if self.failure and not self.failure[0].exists():
            self._clear_failure()
            return True
        return False

    def _set_progress(self, text):
        self.progress = text

    # ---- periodic work ------------------------------------------------
    def _poll_mic(self):
        while True:
            try:
                self.detected = detector.detect(self.cfg)
            except Exception:  # noqa: BLE001
                self.detected = ([], set())
            time.sleep(2)

    def tick(self):
        now = time.monotonic()
        s = self.session
        if self._drop_stale_failure() and not s:
            self.detail.config(text="")
        if s:
            self.status.config(text="● Recording" + (" screen" if s.mode == "screen" else ""), foreground="#d32f2f")
            self.timer.config(text=fmt_time(s.elapsed()))
            sys_level, mic_level = s.levels()
            self.bars["sys"]["value"] = min(100, sys_level * 300)
            self.bars["mic"]["value"] = min(100, mic_level * 300)
        else:
            if self._stopping or self.busy:
                self.status.config(text="Saving...", foreground="#e65100")
            else:
                self.status.config(text="Idle", foreground="")
            self.timer.config(text="")
            self.bars["sys"]["value"] = 0
            self.bars["mic"]["value"] = 0
            if not s and not (self.session or self._stopping) and self.progress and not self.busy:
                self.detail.config(text=self.progress, foreground="#b00020" if "failed" in self.progress else "#666")
        if self.busy and self.progress:
            self.detail.config(text=self.progress, foreground="#666")

        meetings, held = self.detected
        apps = sorted({name for name, _ in meetings})
        self.call_label.config(text=("Meeting detected: " + ", ".join(apps)) if apps else "No meeting detected")
        if not meetings:
            self.suppress_auto = False
        if self.auto_var.get():
            if apps and not s and not self._stopping and not self.suppress_auto:
                self.call_since = self.call_since or now
                if now - self.call_since >= START_DELAY:
                    if self.start("audio", label=apps[0].lower(), auto=True) is None:
                        self.keep = {app for _, app in meetings}
                    self.call_since = None
            else:
                self.call_since = None
            if s and self.auto_started:
                if detector.call_active(meetings, held, self.keep):
                    self.gone_since = None
                else:
                    self.gone_since = self.gone_since or now
                    if now - self.gone_since >= STOP_DELAY:
                        self.gone_since = None
                        self.stop()
                # a call left open (e.g. overnight) keeps the mic, so silence has to end it
                quiet = self.cfg.get("silence_stop_minutes") or 0
                if self.session and quiet > 0 and self.session.activity.quiet_for(quiet * 60):
                    self.stop()
        if self.tray:
            self.tray.title = ("Recording " + fmt_time(s.elapsed())) if s else "Meeting Recorder"
        self._refresh_snapshot(s, apps)
        self._sync_buttons()
        self.root.after(500, self.tick)

    # ---- meeting list -------------------------------------------------
    def _meetings(self, limit=None):
        root = Path(self.cfg["audio_root"])
        out = []
        if root.exists():
            for d in sorted(root.iterdir(), reverse=True):
                meta = d / "meta.json"
                if d.is_dir() and meta.exists():
                    try:
                        out.append((d, json.loads(meta.read_text(encoding="utf-8"))))
                    except (OSError, ValueError):
                        continue
                    if limit and len(out) >= limit:
                        break
        return out

    def refresh_list(self):
        selected = self.tree.selection()
        rows = self._meetings()
        wanted = [str(d) for d, _ in rows]
        if list(self.tree.get_children()) != wanted:
            self.tree.delete(*self.tree.get_children())
            for d, m in rows:
                self.tree.insert("", "end", iid=str(d), values=self._row(d, m))
        else:
            for d, m in rows:
                self.tree.item(str(d), values=self._row(d, m))
        if selected and self.tree.exists(selected[0]):
            self.tree.selection_set(selected[0])
        self.root.after(3000, self.refresh_list)

    @staticmethod
    def _row(d, m):
        name = m.get("title") or m.get("label")
        label = f" ({name})" if name else ""
        mode = " [screen]" if m.get("mode") == "screen" else ""
        length = fmt_time(m["duration_s"]) if "duration_s" in m else ""
        status = STATUS_TEXT.get(m.get("status", ""), m.get("status", ""))
        return (m.get("started", d.name).replace("T", " ")[:16] + label + mode, length, status)

    def _selected(self):
        sel = self.tree.selection()
        if not sel:
            messagebox.showinfo("Meeting Recorder", "Select a meeting in the list first.")
            return None
        return Path(sel[0])

    def open_folder(self, d=None):
        d = d or self._selected() or Path(self.cfg["audio_root"])
        os.startfile(d)

    def view_notes(self, d=None):
        d = d or self._selected()
        if not d:
            return
        win = tk.Toplevel(self.root)
        win.title(d.name)
        win.geometry("720x560")
        text = tk.Text(win, wrap="word", font=("Segoe UI", 10), padx=10, pady=10)
        sb = ttk.Scrollbar(win, command=text.yview)
        text.configure(yscrollcommand=sb.set)
        sb.pack(side="right", fill="y")
        text.pack(fill="both", expand=True)
        parts = []
        for name in ("summary.md", "transcript.md"):
            p = d / name
            if p.exists():
                parts.append(p.read_text(encoding="utf-8"))
        meta = json.loads((d / "meta.json").read_text(encoding="utf-8"))
        if meta.get("error"):
            parts.insert(0, f"Error: {meta['error']}\n")
        text.insert("1.0", "\n\n---\n\n".join(parts) or "Nothing transcribed yet.")
        text.configure(state="disabled")

    def reprocess(self, d=None):
        d = d or self._selected()
        if not d:
            return
        self.busy += 1
        self.processing.add(self._key(d))

        def work():
            try:
                self._process(d)
            finally:
                self.processing.discard(self._key(d))
                self.busy -= 1
        threading.Thread(target=work, daemon=True).start()

    @staticmethod
    def _key(d):
        return os.path.normcase(os.path.abspath(d))

    def delete_meeting(self, d, force=False):
        """Move a meeting folder and its screen video to the Recycle Bin. Returns an error string or None."""
        if not force and self._key(d) in self.processing:
            return "That meeting is recording or being processed"
        try:
            screen = json.loads((d / "meta.json").read_text(encoding="utf-8")).get("screen_file")
        except (OSError, ValueError):
            screen = None
        videos = [Path(screen).with_suffix(ext) for ext in (".mkv", ".mp4")] if screen else []
        try:
            trash.recycle(d, *videos)
        except OSError as e:
            return str(e)

    def delete_selected(self):
        d = self._selected()
        if not d:
            return
        if not messagebox.askyesno("Delete meeting", f"Move '{d.name}' and its screen video to the Recycle Bin?"):
            return
        error = self.delete_meeting(d)
        if error:
            messagebox.showerror("Delete meeting", error)
        elif self.tree.exists(str(d)):
            self.tree.delete(str(d))

    # ---- dashboard API (called from HTTP threads) ---------------------
    def _refresh_snapshot(self, s, apps):
        snap = {
            "state": "recording" if s else "stopping" if self._stopping else "processing" if self.busy else "idle",
            "autoRecord": self.auto_var.get(),
            "callApps": sorted(set(apps)),
            "recording": {"mode": s.mode, "label": s.label, "auto": self.auto_started,
                          "elapsed": round(s.elapsed(), 1)} if s else None,
            "progress": self.progress if self.busy and self.progress else None,
            "warning": self.warning,
        }
        with self._snap_lock:
            self._snap = snap

    def _on_tk(self, fn, timeout=5):
        """Run fn on the tk thread and wait for its result (error string or None)."""
        done = threading.Event()
        out = []

        def run():
            try:
                out.append(fn())
            except Exception as e:  # noqa: BLE001
                out.append(str(e) or repr(e))
            done.set()
        self.root.after(0, run)
        return out[0] if done.wait(timeout) else "Timed out waiting for the app"

    def _meeting_dir(self, meeting_id):
        d = api.resolve_meeting(self.cfg["audio_root"], meeting_id)
        if d is None:
            raise ValueError("Unknown meeting")
        return d

    def api_status(self):
        with self._snap_lock:
            snap = dict(self._snap)
        snap["meetings"] = [api.meeting_json(d, m) for d, m in self._meetings(limit=6)]
        return snap

    def api_start(self, mode):
        return self._on_tk(lambda: self.start(mode, quiet=True))

    def api_stop(self):
        def run():
            if not self.session or self._stopping:
                return "Not recording"
            self._finish()
        return self._on_tk(run)

    def api_discard(self):
        def run():
            if not self.session or self._stopping:
                return "Not recording"
            self.discard()
        return self._on_tk(run)

    def api_delete(self, meeting_id):
        return self._on_tk(lambda: self.delete_meeting(self._meeting_dir(meeting_id)))

    def api_auto(self, enabled):
        def run():
            self.auto_var.set(enabled)
            self._save_auto()
        return self._on_tk(run)

    def api_open(self, meeting_id):
        return self._on_tk(lambda: self.open_folder(self._meeting_dir(meeting_id)))

    def api_notes(self, meeting_id):
        return self._on_tk(lambda: self.view_notes(self._meeting_dir(meeting_id)))

    def api_reprocess(self, meeting_id):
        def run():
            d = self._meeting_dir(meeting_id)
            if self.session and self.session.dir == d:
                return "That meeting is still recording"
            self.reprocess(d)
        return self._on_tk(run)

    def api_show(self):
        return self._on_tk(self.show)

    def api_settings(self):
        def run():
            self.show()  # the dialog is transient, so it stays hidden while the main window is
            self.settings()
        return self._on_tk(run)

    # ---- settings -----------------------------------------------------
    def settings(self):
        win = tk.Toplevel(self.root)
        win.title("Settings")
        win.transient(self.root)
        win.grab_set()
        cfg = config.load()
        try:
            mics, outs = recorder.list_devices()
        except Exception:  # noqa: BLE001
            mics, outs = [], []
        vars_ = {k: tk.StringVar(value=cfg.get(k) or "") for k in ("audio_root", "video_root", "mic_device",
                                                                     "output_device")}
        auto_var = tk.BooleanVar(value=cfg["autostart"])
        grid = ttk.Frame(win, padding=14)
        grid.pack(fill="both", expand=True)

        def folder_row(r, label, key):
            ttk.Label(grid, text=label).grid(row=r, column=0, sticky="w", pady=4)
            ttk.Entry(grid, textvariable=vars_[key], width=38).grid(row=r, column=1, pady=4, padx=6)
            ttk.Button(grid, text="...", width=3, command=lambda: vars_[key].set(
                filedialog.askdirectory(initialdir=vars_[key].get() or None) or vars_[key].get())
            ).grid(row=r, column=2)

        folder_row(0, "Audio + transcripts", "audio_root")
        folder_row(1, "Screen videos", "video_root")
        ttk.Label(grid, text="Microphone").grid(row=2, column=0, sticky="w", pady=4)
        ttk.Combobox(grid, textvariable=vars_["mic_device"], values=[""] + mics, width=36).grid(
            row=2, column=1, columnspan=2, sticky="w", padx=6)
        ttk.Label(grid, text="Capture audio from").grid(row=3, column=0, sticky="w", pady=4)
        ttk.Combobox(grid, textvariable=vars_["output_device"], values=[""] + outs, width=36).grid(
            row=3, column=1, columnspan=2, sticky="w", padx=6)
        ttk.Label(grid, text="Blank device = system default.", foreground="#666").grid(
            row=4, column=1, sticky="w", padx=6)
        ttk.Label(grid, text="Never auto-record for").grid(row=5, column=0, sticky="w", pady=4)
        ignore_var = tk.StringVar(value=", ".join(cfg["ignore_apps"]))
        ttk.Entry(grid, textvariable=ignore_var, width=38).grid(row=5, column=1, columnspan=2, sticky="w", padx=6)
        ttk.Label(grid, text="Comma-separated, e.g. chrome.exe, obs64.exe", foreground="#666").grid(
            row=6, column=1, sticky="w", padx=6)
        ttk.Checkbutton(grid, text="Start with Windows (minimized to tray)", variable=auto_var).grid(
            row=7, column=0, columnspan=3, sticky="w", pady=8)

        def save():
            for k, v in vars_.items():
                cfg[k] = v.get().strip() or None
            cfg["autostart"] = auto_var.get()
            cfg["ignore_apps"] = [a.strip() for a in ignore_var.get().split(",") if a.strip()]
            config.save(cfg)
            set_autostart(cfg["autostart"])
            self.cfg = cfg
            win.destroy()
        ttk.Button(grid, text="Save", command=save).grid(row=8, column=1, sticky="e", pady=6)


def single_instance():
    sock = socket.socket()
    try:
        sock.bind(("127.0.0.1", LOCK_PORT))
    except OSError:
        return None
    return sock


def main():
    lock = single_instance()
    if lock is None:
        sys.exit(0)
    try:
        ctypes.windll.shcore.SetProcessDpiAwareness(1)
    except (AttributeError, OSError):
        pass
    root = tk.Tk()
    App(root, start_hidden="--tray" in sys.argv, dashboard="--dashboard" in sys.argv)
    root.mainloop()


if __name__ == "__main__":
    main()
