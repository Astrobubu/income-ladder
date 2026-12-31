// Small shared helpers for the dashboard cards.
import { invoke } from "@tauri-apps/api/core";
import { isPermissionGranted, requestPermission, sendNotification } from "@tauri-apps/plugin-notification";

export const $ = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;

export function esc(s: string) {
  return s.replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]!);
}

export const pad2 = (n: number) => String(n).padStart(2, "0");

/** "YYYY-MM-DD" in local time. */
export function dayKey(d: Date) {
  return `${d.getFullYear()}-${pad2(d.getMonth() + 1)}-${pad2(d.getDate())}`;
}

export function addDays(d: Date, n: number) {
  const out = new Date(d);
  out.setDate(out.getDate() + n);
  return out;
}

/** "HH:MM", 24-hour: for comparing times, not for showing them (that's `time12`). */
export const hhmm = (d: Date) => `${pad2(d.getHours())}:${pad2(d.getMinutes())}`;

/** What the user sees: "4:05 PM". Takes a Date or a 24-hour "HH:MM". */
export function time12(t: Date | string) {
  const [h, m] = (typeof t === "string" ? t : hhmm(t)).split(":").map(Number);
  return `${h % 12 || 12}:${pad2(m)} ${h < 12 ? "AM" : "PM"}`;
}

/** 75 → "01:15", 3725 → "1:02:05". Negative counts as 0. */
export function clock(totalSec: number) {
  const s = Math.max(0, Math.floor(totalSec));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  return h ? `${h}:${pad2(m)}:${pad2(s % 60)}` : `${pad2(m)}:${pad2(s % 60)}`;
}

/** Rough, for "resets in …": "45m", "2h 14m", "4d 15h". */
export function roughly(ms: number) {
  const min = Math.max(0, Math.round(ms / 60000));
  if (min < 60) return `${min}m`;
  const h = Math.floor(min / 60);
  if (h < 24) return `${h}h ${pad2(min % 60)}m`;
  return `${Math.floor(h / 24)}d ${h % 24}h`;
}

// ---------- one shared 1 Hz tick, lined up with the wall-clock second ----------
type Tick = (now: Date) => void;
const ticks: Tick[] = [];
export function everySecond(fn: Tick) {
  ticks.push(fn);
  if (ticks.length === 1) schedule();
}
function schedule() {
  setTimeout(() => {
    const now = new Date();
    for (const fn of ticks) {
      try {
        fn(now);
      } catch (e) {
        console.error(e);
      }
    }
    schedule();
  }, 1000 - (Date.now() % 1000) + 5);
}

// ---------- settings (dashboard.json) ----------
export type Settings = {
  prayer: {
    sound: "notification" | "full";
    muted: boolean;
    adhanFile: string | null;
    iqamahOffsets: Record<string, number>;
    /** minutes before the Iqamah that the pop-up shows; 0 = off */
    iqamahPopup: number;
  };
  pomodoro: { focus: number; shortBreak: number; longBreak: number; longEvery: number; sound: boolean };
  quota: { refreshMinutes: number };
  recorder: { port: number };
  ui: { theme: Theme };
};

export const getSettings = () => invoke<Settings>("get_settings");
export const setSetting = (pointer: string, value: unknown) => invoke("set_setting", { pointer, value });

// ---------- theme ----------
export type Theme = "color" | "dark";

/**
 * Put the theme on <html>. dashboard.json is the real setting; localStorage keeps a copy so the
 * page (and the Iqamah pop-up) can paint in the right colours before the settings arrive.
 */
export function applyTheme(theme?: Theme) {
  let t = theme;
  try {
    if (t) localStorage.setItem("theme", t);
    else t = (localStorage.getItem("theme") as Theme | null) ?? "color";
  } catch {
    t ??= "color";
  }
  document.documentElement.dataset.theme = t;
}

// ---------- Windows notifications ----------
let allowed: boolean | null = null;
export async function notify(title: string, body: string) {
  try {
    if (allowed === null) {
      allowed = (await isPermissionGranted()) || (await requestPermission()) === "granted";
    }
    if (allowed) sendNotification({ title, body });
  } catch (e) {
    console.error("notification failed", e);
  }
}

// ---------- sounds ----------
/** Short two-note chime. The audio context is closed right after, so nothing idles in the background. */
export function chime() {
  try {
    const ctx = new AudioContext();
    const t0 = ctx.currentTime;
    [660, 880].forEach((freq, i) => {
      const osc = ctx.createOscillator();
      const gain = ctx.createGain();
      osc.type = "sine";
      osc.frequency.value = freq;
      const start = t0 + i * 0.22;
      gain.gain.setValueAtTime(0, start);
      gain.gain.linearRampToValueAtTime(0.25, start + 0.02);
      gain.gain.exponentialRampToValueAtTime(0.001, start + 0.6);
      osc.connect(gain).connect(ctx.destination);
      osc.start(start);
      osc.stop(start + 0.62);
    });
    setTimeout(() => ctx.close(), 1200);
  } catch (e) {
    console.error("chime failed", e);
  }
}

/** Softer three-note bell for the Iqamah pop-up, so it doesn't sound like the Pomodoro chime. */
export function bell() {
  try {
    const ctx = new AudioContext();
    const t0 = ctx.currentTime;
    [587.33, 783.99, 987.77].forEach((freq, i) => {
      const start = t0 + i * 0.32;
      // a sine plus a quiet octave above reads as a bell rather than a beep
      [1, 2].forEach((mult, j) => {
        const osc = ctx.createOscillator();
        const gain = ctx.createGain();
        osc.type = "sine";
        osc.frequency.value = freq * mult;
        const peak = j ? 0.05 : 0.22;
        gain.gain.setValueAtTime(0, start);
        gain.gain.linearRampToValueAtTime(peak, start + 0.015);
        gain.gain.exponentialRampToValueAtTime(0.001, start + 1.4);
        osc.connect(gain).connect(ctx.destination);
        osc.start(start);
        osc.stop(start + 1.45);
      });
    });
    setTimeout(() => ctx.close(), 2600);
  } catch (e) {
    console.error("bell failed", e);
  }
}

/** Fill a segmented control with choices and keep the picked one marked. */
export function segmented<T extends string | number>(
  el: HTMLElement,
  options: { value: T; label: string }[] | null,
  current: T,
  onPick: (v: T) => void,
) {
  if (options) {
    el.innerHTML = "";
    for (const o of options) {
      const b = document.createElement("button");
      b.type = "button";
      b.setAttribute("role", "radio");
      b.dataset.v = String(o.value);
      b.textContent = o.label;
      el.appendChild(b);
    }
  }
  const buttons = [...el.querySelectorAll<HTMLButtonElement>("button")];
  const mark = (v: T) => buttons.forEach((b) => b.setAttribute("aria-checked", String(b.dataset.v === String(v))));
  mark(current);
  buttons.forEach((b) =>
    b.addEventListener("click", () => {
      const raw = b.dataset.v!;
      const v = (typeof current === "number" ? Number(raw) : raw) as T;
      mark(v);
      onPick(v);
    }),
  );
  return mark;
}
