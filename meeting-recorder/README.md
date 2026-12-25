# Meeting Recorder

Small Windows app that records meetings (Google Meet, Teams, Zoom, Webex, Skype, Slack, GoTo, web or desktop),
transcribes them and writes a summary of the tasks and asks.

- **Audio:** system audio (what others say) and your mic, saved as small mp3s.
- **Screen:** optional, pick which monitor. Saved as mp4 with the audio.
- **Auto-record:** starts audio when a *meeting* is on, stops ~25 s after it ends. An app holding the mic counts
  only if it is in `meeting_apps` (Zoom, Teams, Webex, Skype, Slack, GoTo), or it is a browser (`browser_apps`) with a
  meeting site in a window title (`meeting_sites`: Meet, Zoom, Teams, Webex, Jitsi, Whereby). Dictation tools, bots,
  Discord, games etc. never trigger it. After a browser meeting starts, the recording lasts while that browser still
  holds the mic, so switching tabs is fine. All three lists are in `config.json`; `ignore_apps` still applies.
- **Silence:** an auto recording also stops after 15 minutes with almost no sound on either side, so a call left open
  overnight doesn't record all night. It won't start again until that call is over. `silence_stop_minutes` in
  `config.json`; 0 turns it off. Recordings you start yourself never stop on their own.
- **After a recording:** mixes the tracks, transcribes in 4-minute chunks (`transcribe_backend`: `openai`, key in
  `OPENAI_API_KEY`, or `local` = whisper.cpp + Whisper large-v3-turbo on the GPU), then one cheap LLM call (OpenRouter, `openrouter_model` = deepseek/deepseek-v4-flash, key in the
  `OPENROUTER_API_KEY` env var; falls back to headless `claude -p`) writes Context, People, Summary, Tasks and a title.
  The meeting folder is renamed `<date> <time> <title>`; the title is also in `meta.json`. `user_name` / `user_context`
  in config.json tell the model who you are so it gets client vs provider right. `summary_backend`: `openrouter`,
  `claude` or `none`. If the analysis fails the transcript is kept and `meta.json` gets a `note`. Whisper paths are
  `whisper_*` in config.json (default `D:/Temp/local-whisper/whispercpp`; the cuBLAS 11 DLL dir is added to PATH for the GTX 980M).
  `python retitle.py <meeting folder>...` titles and renames old meetings from their transcript.md. Re-process any time; the raw tracks are never deleted.

Output: `%USERPROFILE%\Meetings\<date time> <app>\` with `system.mp3`, `mic.mp3`, `meeting.mp3`,
`transcript.md`, `summary.md`, `meta.json`. Screen videos go to `D:\Meetings\Screens` (change in Settings), or `Screens` beside the audio when that drive is missing.
Raw tracks are never deleted, so Re-process is always safe.

Run: `pythonw run.pyw` (or the desktop shortcut). `--tray` starts it hidden.
`--dashboard` starts it hidden with no tray icon, for the dashboard app to control (recording, auto-record and processing work as usual).

## Local API
Always on, `127.0.0.1:47654` only (`api_port` in config.json), CORS open. JSON in, JSON out.
Spec: `../docs/dashboard-design.md`.

- `GET /api/status`: `state` (idle/recording/stopping/processing), `autoRecord`, `callApps` (meeting names, e.g. `["Google Meet"]`), `recording`, `progress`, `warning`, newest 6 `meetings`.
- `POST /api/start {"mode":"audio"|"screen"}`, `/api/stop`, `/api/auto {"enabled":bool}`
- `POST /api/discard`: stop the recording and throw it away (no transcription, no OpenAI call); folder and screen video go to the Recycle Bin
- `POST /api/open|notes|reprocess|delete {"id": "<meeting folder name>"}`; delete moves the folder and its screen video to the Recycle Bin (refused while it is recording or processing)
- `POST /api/show` (main window), `/api/settings`

POSTs answer `{"ok":true}` or `{"ok":false,"error":"..."}`. A failed start in dashboard mode is returned and also shown as `warning`.
Tests: `python -m unittest discover -s tests`.
Install: `pip install -r requirements.txt` (needs ffmpeg on PATH).
Manual end-to-end check: `python tests/smoke.py <scratch-dir>` (plays a spoken sentence through the speakers).
