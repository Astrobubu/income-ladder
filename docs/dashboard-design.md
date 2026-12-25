# Right-screen dashboard (2026-10-20)

Income Ladder grows from a 640×284 widget into a dashboard that fills the right-hand monitor.
It replaces three separate apps:

| Was | Becomes |
|---|---|
| Income Ladder (Tauri) | the revenue card, unchanged apart from the looping animations |
| Windows Prayer Time (.NET, `D:\Apps\WindowsPrayerTime`) | prayer card + `src-tauri/src/prayer.rs` |
| QuotaNotch (.NET, `D:\Apps\QuotaNotch`) | AI usage card + `src-tauri/src/quota.rs` |
| Meeting Recorder (Python, `~/tempapps/meeting-recorder`) | recorder card; the Python engine keeps running headless (`--dashboard`) and serves a local HTTP API |
| (new) | Pomodoro card |
| (new, 2026-10-25) | Athkar card, Iqamah pop-up window, dark mode |

## Rules

- **Keep the Income Ladder look**: Fredoka, 4px ink outlines, 26px radius, hard drop shadow (`0 7px 0 ink`), night-sky gradients, yellow pill, orange/pink/teal accents.
- **No looping animations.** Nothing runs forever: no stripe on the bar, no twinkling stars, no breathing/blinking/waving characters, no pulsing record dot. Transitions on a state change are fine (bar sliding, count-up, confetti when a milestone is passed).
- Clocks and countdowns update their text once a second at most. No CSS transitions on per-second updates.
- Room to add more cards later: a CSS grid, one card per feature.

## Window

- Borderless, opaque, no taskbar button, not always-on-top. It covers the **work area of the right-most monitor** (or the one saved in `dashboard.json` → `window.monitor`; the tray has "Move to next screen").
- Alt+F4 hides it; Quit is in the tray.
- **Minimize** (button next to Dark mode): minimizes the whole dashboard. It gets a taskbar button while minimized (`set_skip_taskbar(false)`), dropped again when it's restored (a `Resized` event while not minimized); the tray icon restores it too. WebView2 runs with timer throttling off (`--disable-background-timer-throttling`, `IntensiveWakeUpThrottling` disabled) so prayer alerts and the Iqamah pop-up stay on time while it's minimized or hidden; the pop-up window's args must match.
- **Dark mode**: the "Dark mode" button at the top left of the right column. Same shapes and ink outlines, near-black cards with a faint tint of each card's colour, quieter accents and buttons. Saved in `dashboard.json` → `ui.theme` (`"color"` | `"dark"`); a copy in localStorage paints the right colours before the settings load.

## Settings

- `%APPDATA%\com.ahmad.incomeladder\ladder.json`: revenue, as before.
- `%APPDATA%\com.ahmad.incomeladder\dashboard.json`: everything else (`settings.rs` has the defaults). Created on first run; the prayer section is imported from `%APPDATA%\WindowsPrayerTime\settings.json`.

## Cards

**Prayer**: next prayer, its time and a countdown; Iqamah countdown after the Adhan; today's six times with the next one highlighted; Hijri date; location.
- A clear **Sound on / Silenced** toggle on the card.
- Mode: **Notification** (Windows toast) or **Full Adhan** (toast + plays the Adhan audio). A Stop button shows while it plays.
- Full Adhan plays `prayer.adhanFile` if set (picked with a button), else the bundled 10 s cue (`public/sounds/adhan-cue.wav`). The original full MP3 isn't on this PC.
- Iqamah: no Windows notification. After the Adhan the big countdown switches to the Iqamah (the prayer stays highlighted in the list). The Iqamah countdown (only that one) turns amber in the last 5 minutes, light red in the last 2 and bright red in the last minute. The Adhan countdown stays white.
- **Iqamah pop-up** (asked for on 2026-10-25): `prayer.iqamahPopup` minutes (Off / 5 / 10, default 5) before each Iqamah, a small always-on-top window (`popup.html`, label `iqamah`) slides in at the right edge of the **primary** screen with a three-note bell. It never shows before that prayer's Adhan (Maghrib's Iqamah is 3 min after it, so that one appears at the Adhan). It counts down with the same urgency colours, says "Now" at the Iqamah, and closes itself a minute later or on ✕. It doesn't take the keyboard focus (created visible with `focused(false)`; showing it later would activate it). The bell follows Sound on / Silenced and stays quiet when the Full Adhan is starting at the same moment. "Test" next to the setting shows one.

**Athkar** (bottom row, next to the recorder): morning athkar from Fajr to Dhuhr, evening athkar from Asr to Isha; between them it shows the one coming next (`src/athkar.ts`, Arabic in Amiri, fully vowelled). **Items and order follow the user's "أذكار المسلم" desktop app** (`%LOCALAPPDATA%\Programs\athkar-desktop`, `athkar-data.json` inside `resources\app.asar`): 24 morning, 24 evening, checked position by position against it on 2026-10-28. The user called the first order "bad"; don't reorder by Hisn al-Muslim again.
- **Kept simple on purpose** (user, 2026-10-25): the Arabic text and ‹ › only. No progress bar, no counter, no "1 of 22", no English label (the English gist is only a hover tooltip), no minimizing of the card. A first version had all of those and was rejected.
- The sun/moon switch reads the other session. A new window (Fajr / Asr) starts its list from the top; the position is kept in localStorage (`athkar`).
- The card is always there, so the recorder next to it drops its meetings list (still in "Open recorder").

**Home** (under the Pomodoro, added 2026-10-26): the Tuya smart kettle. Current temperature, − target + (5° steps, 40–100), On / Stop. Local only: `src-tauri/src/home.rs` speaks Tuya 3.3 on TCP 6668 (AES-128-ECB + CRC32 frames), no cloud.
- Device in `%APPDATA%\com.ahmad.incomeladder\home.json` (`kettle.id/ip/key/version/dps`), copied from the Mac mini (`omarchy`, `~/.local/share/iot/devices.json`, pulled from the Tuya cloud on 2026-10-08; it also has `tuya.py` and logs the kettle every 5 min to `sensors.db`). The local key is secret; that file never leaves the PC. A factory reset of the kettle means a new key from the cloud.
- **Gentle heat** (asked for 2026-10-26, "a pulsing check system"): the kettle's thermometer barely moves while it heats and only catches up after the heater stops (~15 s delay). Set to 80, the kettle switched off at a reading of 80 and the water boiled. A first fix that switched off early by watching the reading's climb also overshot by 16° on the real kettle (a little water heats ~2°C/s). What's shipped: below 96° "On" heats in **timed pulses and only trusts settled readings**: a 1.5–4 s probe, settle (the reading's peak is the water), work out seconds-per-degree for this fill, then pulses sized to ~70% of the remaining gap, settling after each, until within 2° (it lands 0–2.5° under, a few minutes). A pulse that shows no rise makes the next one longer; a run that replaces another (target changed mid-run) settles first. The reading during a pulse is only an emergency stop. The kettle's own setpoint stays at the target as a backstop if the PC loses it. 96° and up is a plain boil.
- Tests: `home::tests::sim_matches_the_real_run` checks the simulated kettle reproduces the real 2026-10-26 run (reading ~60 at switch-off, 84 after 15 s, 96 after a minute); `gentle_*` run the controller against it for little/half/full water, warm starts, a mid-run target change. `live_kettle_*` (ignored by default) talk to the real kettle: read-only, and a setpoint round trip that never switches it on.
- Govee lights were asked for and then dropped ("forget govee").

**AI usage**: Claude and Codex, each with the 5-hour session and weekly remaining %, reset times, and fresh/stale/signed-out state. Refreshes every `quota.refreshMinutes` (5) and on demand.

**Pomodoro**: focus 25/30/35/40/45 min, short break 5/10, long break 10/15, long break after every 4 focus sessions. Start/Pause, Reset, Skip. When a phase ends: chime + toast, and the next phase waits for Start. State survives a restart. Today's completed sessions and focus minutes.

**Meeting recorder**: status (idle / call detected / recording + timer / processing / done), Record audio, Record screen + audio, Stop, Auto-record toggle, last few meetings (open summary, open folder), Settings (opens the Python settings window).

## Meeting recorder HTTP API

`http://127.0.0.1:47654` (port from `dashboard.json` → `recorder.port`), CORS open. The dashboard calls the Tauri command `recorder_ensure` on start; it launches `pythonw run.pyw --dashboard` when nothing answers. `--dashboard` = hidden window, no tray icon.

| Method | Path | Body | Does |
|---|---|---|---|
| GET | `/api/status` | | full state, see below |
| POST | `/api/start` | `{"mode":"audio"\|"screen"}` | start recording |
| POST | `/api/stop` | | stop (then processing runs as before) |
| POST | `/api/discard` | | stop and throw the recording away: no transcription or summary, folder + screen video go to the Recycle Bin. `{"ok":false,"error":"Not recording"}` when idle |
| POST | `/api/auto` | `{"enabled":bool}` | auto-record on/off (saved to config) |
| POST | `/api/open` | `{"id"}` | open that meeting's folder |
| POST | `/api/notes` | `{"id"}` | open the summary/transcript viewer window |
| POST | `/api/reprocess` | `{"id"}` | re-run transcription + summary |
| POST | `/api/delete` | `{"id"}` | move that meeting's folder + screen video to the Recycle Bin (never a permanent delete). Refused with `ok:false` while it is being recorded or processed |
| POST | `/api/show` | | show the full Python window |
| POST | `/api/settings` | | open the Python settings dialog |

`/api/status`:
```json
{
  "state": "idle" | "recording" | "stopping" | "processing",
  "autoRecord": true,
  "callApps": ["Google Meet"],
  "recording": { "mode": "audio", "label": "teams", "auto": true, "elapsed": 754.2 } | null,
  "progress": "Transcribing 2/5" | null,
  "warning": null,
  "meetings": [ { "id": "2026-10-20 10-02 teams", "title": "teams", "when": "2026-10-20T10:02:00",
                  "durationSec": 1830, "status": "done", "hasSummary": true } ]
}
```
`callApps` lists the meetings detected right now by display name ("Google Meet", "Zoom", "Teams (web)"...), not raw apps; apps that merely hold the mic are not listed. Auto-record only starts for these.

POSTs answer `{"ok":true}` or `{"ok":false,"error":"..."}`.
