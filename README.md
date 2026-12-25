# Income Ladder

A desktop dashboard (Tauri v2) that fills one screen (the right-most monitor by default):

- **Monthly revenue** climbing a ladder of milestones toward the 10K AED goal (the original widget)
- **Prayer times** with a countdown that switches to the Iqamah after each Adhan; the Iqamah countdown turns amber, then red, in the last 5 / 2 / 1 minutes; a Sound on / Silenced toggle and Notification or Full Adhan alerts (Adhan only, no Iqamah notification)
- **Pomodoro** with 25–45 min focus, 5/10 min short and 10/15 min long breaks
- **AI usage left** for Claude Code and Codex (the accounts already signed in on this PC)
- **Meeting recorder** controls for the Python recorder in `~/tempapps/meeting-recorder`

It replaces Windows Prayer Time and QuotaNotch, and runs the meeting recorder headless. Design notes: [docs/dashboard-design.md](docs/dashboard-design.md).

Nothing on the screen loops: no moving stripes, twinkling stars or idle character animation. Things only move when a value changes.

![Income Ladder widget](docs/widget.png)

## Changing things

**Revenue:** `%APPDATA%\com.ahmad.incomeladder\ladder.json` (tray → **Open ladder.json**). The widget picks up edits within about 3 seconds.

- `current`: this month's revenue. You can also double-click the number on the widget, type the new amount and press Enter.
- `goal`, `scaleMax`: the goal (gold flag) and the right end of the bar.
- `milestones[]`: each one has `amount`, `name`, `note` (shown on hover) and `kind`:
  - `person`: a character, drawn from its `look` (see below)
  - `flag`: a small flag in its `color`
  - `goal`: the big gold flag
- A `look` has `skin`, `hair`, `beard` (`none`/`short`/`full`/`long`), `beardColor`, `outfit` and `headwear` (`none`/`ghutra`).
- `you.look`: your face on the orange badge.

When you pass a milestone, that character cheers and confetti goes off.

**Everything else:** `%APPDATA%\com.ahmad.incomeladder\dashboard.json` (tray → **Open dashboard.json**), created on first run. Its prayer section is imported from the old Windows Prayer Time settings. Restart the app after editing it by hand.

- `prayer`: location (`city`/`country` or `latitude`/`longitude` with `locationMode`), `method` (null = automatic), `school`, `iqamahOffsets`, `corrections`, `sound` (`notification`/`full`), `muted`, `adhanFile` (full Adhan audio; null = the bundled 10-second cue)
- `pomodoro`: default lengths and `sound`
- `quota.refreshMinutes` (with two or more accounts in claude-swap, the card lists each one)
- `recorder`: `python`, `script` and `port` of the meeting recorder
- `window.monitor`: which screen to fill (tray → **Move to next screen** sets it)

## Tray menu
Edit amount · Open ladder.json · Open dashboard.json · Move to next screen · Start with Windows · Quit

Alt+F4 hides the dashboard; click the tray icon to bring it back.

## Dev
The build output goes to `D:/build/income-ladder/target` (see `src-tauri/.cargo/config.toml`).
This machine's VS 18 install is missing its C headers, so build through the VS 2019 env wrapper:

```
D:\build\income-ladder\cargo-vs.cmd npm run tauri dev
D:\build\income-ladder\cargo-vs.cmd npm run tauri build
npm test            # ladder, prayer schedule and pomodoro maths
cd src-tauri && D:\build\income-ladder\cargo-vs.cmd cargo test
```
