// Athkar card: morning athkar from Fajr, evening athkar from Asr. One at a time, ‹ › to move.
// Where you are in each list lives in localStorage and starts over when a new window begins.
import "@fontsource/amiri/arabic-400.css";
import { athkar, sessionFor, SESSION_LABEL, type Dhikr, type Session } from "./athkar";
import { onPrayerDay } from "./prayerCard";
import type { PrayerTime } from "./prayerTimes";
import { $, dayKey, everySecond, hhmm, segmented } from "./util";

const KEY = "athkar";
const SUN = `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" aria-hidden="true"><circle cx="12" cy="12" r="4.5"/><path d="M12 2.5v2M12 19.5v2M2.5 12h2M19.5 12h2M5.3 5.3l1.4 1.4M17.3 17.3l1.4 1.4M5.3 18.7l1.4-1.4M17.3 6.7l1.4-1.4"/></svg>`;
const MOON = `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linejoin="round" aria-hidden="true"><path d="M19.5 14.5A8 8 0 0 1 9.5 4.5a8 8 0 1 0 10 10z"/></svg>`;

type Saved = { autoKey: string; at: Record<Session, number> };

let times: PrayerTime[] | null = null;
let session: Session = "morning";
let list: Dhikr[] = [];
let at: Record<Session, number> = { morning: 0, evening: 0 };
/** day + session the card last switched to on its own; a new one starts that list from the top */
let autoKey = "";
let markSession: (v: Session) => void = () => {};

export function initAthkar() {
  try {
    const saved = JSON.parse(localStorage.getItem(KEY) ?? "{}") as Partial<Saved>;
    autoKey = saved.autoKey ?? "";
    if (saved.at) at = { morning: saved.at.morning ?? 0, evening: saved.at.evening ?? 0 };
  } catch {
    // start fresh
  }

  const [am, pm] = $("ath-session").querySelectorAll("button");
  am.innerHTML = SUN;
  pm.innerHTML = MOON;
  markSession = segmented($("ath-session"), null, session, (v) => {
    open(v);
    render(true);
  });
  $("ath-prev").addEventListener("click", () => go(-1));
  $("ath-next").addEventListener("click", () => go(1));

  onPrayerDay((day) => {
    times = day.times;
    arrange(new Date());
  });
  arrange(new Date(), true);
  everySecond((now) => arrange(now));
}

/** Fajr opens the morning list and Asr the evening one, each from the top. Cheap when nothing changed. */
function arrange(now: Date, first = false) {
  const s = sessionFor(times, hhmm(now));
  const key = `${dayKey(now)}|${s}`;
  if (key === autoKey && !first) return;
  if (key !== autoKey) {
    autoKey = key;
    at[s] = 0;
    save();
  }
  open(s);
  render();
}

function open(s: Session) {
  session = s;
  list = athkar(s);
  at[s] = Math.min(at[s], list.length - 1);
  markSession(s);
}

function go(step: number) {
  at[session] = (at[session] + step + list.length) % list.length;
  save();
  render(true);
}

function save() {
  try {
    const s: Saved = { autoKey, at };
    localStorage.setItem(KEY, JSON.stringify(s));
  } catch {
    // not fatal: the card just starts from the top after a restart
  }
}

/** Rough length without the vowel marks, to pick a font size that fits the card. */
function sizeClass(ar: string) {
  const n = ar.replace(/[ً-ٰٟۖ-ۭ]/g, "").length;
  return n < 40 ? "xl" : n < 120 ? "lg" : n < 230 ? "md" : "sm";
}

function render(swap = false) {
  const d = list[at[session]];
  $("athkar").dataset.session = session;
  $("ath-title").innerHTML = `${session === "morning" ? SUN : MOON}${SESSION_LABEL[session]}`;
  const ar = $("ath-ar");
  ar.textContent = d.ar;
  ar.className = `ath-ar ${sizeClass(d.ar)}`;
  const body = $("ath-body");
  body.title = d.en; // the English gist on hover only
  body.scrollTop = 0;
  if (swap) {
    body.classList.remove("swap");
    void body.offsetWidth; // restart the one-shot fade
    body.classList.add("swap");
  }
}
