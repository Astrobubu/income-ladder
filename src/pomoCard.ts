// Pomodoro card. The state lives in localStorage so a running timer survives a restart.
import {
  advance,
  applyLengths,
  parse,
  pause,
  PHASE_LABEL,
  remaining,
  reset,
  start,
  tick as step,
  untouched,
  type Lengths,
  type Phase,
  type Pomo,
} from "./pomodoro";
import { $, chime, clock, dayKey, everySecond, notify, segmented, setSetting, type Settings } from "./util";

const KEY = "pomodoro";
const RING = 2 * Math.PI * 84; // circumference of the arc in the SVG

let len: Lengths;
let soundOn = true;
let p: Pomo;

export function initPomodoro(settings: Settings) {
  const s = settings.pomodoro;
  len = { focus: s.focus, shortBreak: s.shortBreak, longBreak: s.longBreak, longEvery: s.longEvery };
  soundOn = s.sound;
  let saved: string | null = null;
  try {
    saved = localStorage.getItem(KEY);
  } catch {
    // storage unavailable: start fresh
  }
  p = applyLengths(parse(saved, len, dayKey(new Date())), len);

  const minutes = (list: number[]) => list.map((m) => ({ value: m, label: String(m) }));
  const pick = (field: "focus" | "shortBreak" | "longBreak") => (v: number) => {
    len = { ...len, [field]: v };
    setSetting(`/pomodoro/${field}`, v);
    set(applyLengths(p, len));
  };
  segmented($("pomo-focus"), minutes([25, 30, 35, 40, 45]), len.focus, pick("focus"));
  segmented($("pomo-short"), minutes([5, 10]), len.shortBreak, pick("shortBreak"));
  segmented($("pomo-long"), minutes([10, 15]), len.longBreak, pick("longBreak"));

  $("pomo-go").addEventListener("click", () => set(p.running ? pause(p, Date.now()) : start(p, Date.now())));
  $("pomo-reset").addEventListener("click", () => set(reset(p, len)));
  $("pomo-skip").addEventListener("click", () => set(advance(p, len, false, dayKey(new Date()))));

  // a phase that ran out while the app was closed: move on quietly
  if (p.running && remaining(p, Date.now()) <= 0) p = advance(p, len, true, dayKey(new Date()));
  render(Date.now());
  everySecond((now) => {
    const { state, finished } = step(p, len, now.getTime(), dayKey(now));
    if (finished) {
      set(state);
      announce(finished);
    } else if (state !== p) {
      set(state);
    } else if (p.running) {
      render(now.getTime());
    }
  });
}

function set(next: Pomo) {
  p = next;
  try {
    localStorage.setItem(KEY, JSON.stringify(p));
  } catch {
    // not fatal: the timer just won't survive a restart
  }
  render(Date.now());
}

function announce(finished: Phase) {
  if (soundOn) chime();
  if (finished === "focus") {
    const mins = Math.round(p.total / 60_000);
    notify("Focus done", `Nice. Take your ${mins} min ${p.phase === "long" ? "long break" : "break"}.`);
  } else {
    notify("Break over", "Ready for the next focus session?");
  }
}

function render(now: number) {
  const left = remaining(p, now);
  $("pomo-time").textContent = clock(left / 1000);
  $("pomo-phase").textContent = PHASE_LABEL[p.phase];
  const arc = $("pomo-arc") as unknown as SVGCircleElement;
  arc.style.strokeDasharray = `${RING}`;
  arc.style.strokeDashoffset = `${RING * (1 - (p.total ? left / p.total : 0))}`;

  const card = $("pomo");
  card.classList.toggle("break", p.phase !== "focus");
  card.classList.toggle("running", p.running);

  const go = $("pomo-go");
  const label = p.phase === "focus" ? "" : " break";
  go.textContent = p.running ? "❚❚ Pause" : untouched(p) ? `▶ Start${label}` : "▶ Resume";

  $("pomo-dots").innerHTML = Array.from({ length: len.longEvery }, (_, i) => `<i class="${i < p.doneInRound ? "done" : ""}"></i>`).join("");
  $("pomo-today").textContent = p.sessions
    ? `${p.sessions} today · ${p.focusMin} min focused`
    : "No sessions yet today";
}
