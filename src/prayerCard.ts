// Prayer card: next prayer + countdown, today's times, and the alerts (Adhan toast/audio, Iqamah pop-up).
import { invoke } from "@tauri-apps/api/core";
import { due, events, iqamahReminders, urgency, view, type IqamahReminder, type PrayerDay, type PrayerEvent } from "./prayerTimes";
import { $, addDays, bell, chime, clock, dayKey, esc, everySecond, hhmm, notify, segmented, setSetting, time12, type Settings } from "./util";

let cfg: Settings["prayer"];
let today: PrayerDay | null = null;
let tomorrow: PrayerDay | null = null;
let loadedFor = "";
let loading = false;
let retryAt = 0;
let lastTick = new Date();
let audio: HTMLAudioElement | null = null;
let audioUrl: string | null = null;
let setHijri: (text: string) => void = () => {};
const dayListeners: ((day: PrayerDay) => void)[] = [];

/** Today's times for other cards (the athkar card needs Fajr/Dhuhr/Asr/Isha). Called on every load. */
export function onPrayerDay(fn: (day: PrayerDay) => void) {
  dayListeners.push(fn);
  if (today) fn(today);
}

const BELL = `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M6 16V11a6 6 0 0 1 12 0v5l1.5 2h-15z"/><path d="M10 21h4"/></svg>`;
const BELL_OFF = `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M6 16V11a6 6 0 0 1 12 0v5l1.5 2h-15z"/><path d="M10 21h4"/><path d="M3 3l18 18"/></svg>`;

export async function initPrayer(settings: Settings, onHijri: (text: string) => void) {
  cfg = settings.prayer;
  setHijri = onHijri;

  $("p-mute").addEventListener("click", () => {
    cfg.muted = !cfg.muted;
    setSetting("/prayer/muted", cfg.muted);
    if (cfg.muted) stopAdhan();
    renderMute();
  });
  segmented($("p-mode"), null, cfg.sound, (v) => {
    cfg.sound = v;
    setSetting("/prayer/sound", v);
    renderMode();
  });
  $("p-test").addEventListener("click", () => {
    if (cfg.sound === "full") playAdhan();
    else {
      chime();
      notify("Prayer alerts", "This is what an Adhan alert looks like.");
    }
  });
  $("p-stop").addEventListener("click", stopAdhan);
  segmented(
    $("p-remind"),
    [
      { value: 0, label: "Off" },
      { value: 5, label: "5 min" },
      { value: 10, label: "10 min" },
    ],
    cfg.iqamahPopup,
    (v) => {
      cfg.iqamahPopup = v;
      setSetting("/prayer/iqamahPopup", v);
    },
  );
  $("p-remind-test").addEventListener("click", () =>
    remind({ name: "Test", at: new Date(), iqamah: new Date(Date.now() + (cfg.iqamahPopup || 5) * 60_000) }),
  );
  $("p-file").addEventListener("click", async () => {
    const picked = await invoke<string | null>("pick_adhan_file").catch(() => null);
    if (picked) {
      cfg.adhanFile = picked;
      renderMode();
    }
  });
  renderMute();
  renderMode();

  await load(new Date());
  everySecond(tick);
}

async function load(now: Date) {
  if (loading) return;
  loading = true;
  const key = dayKey(now);
  const [a, b] = await Promise.allSettled([
    invoke<PrayerDay>("get_prayer_day", { date: key }),
    invoke<PrayerDay>("get_prayer_day", { date: dayKey(addDays(now, 1)) }),
  ]);
  loading = false;
  if (a.status === "rejected") {
    retryAt = Date.now() + 5 * 60_000;
    if (!today) {
      $("p-name").textContent = "No times yet";
      $("p-loc").textContent = String(a.reason);
    }
    return;
  }
  today = a.value;
  tomorrow = b.status === "fulfilled" ? b.value : null;
  loadedFor = key;
  retryAt = b.status === "fulfilled" ? 0 : Date.now() + 5 * 60_000;
  for (const fn of dayListeners) fn(a.value);
  renderMeta();
  render(now);
}

function tick(now: Date) {
  if (dayKey(now) !== loadedFor || (retryAt && Date.now() >= retryAt)) load(now);
  if (today) {
    const list = [...events(today, cfg.iqamahOffsets), ...(tomorrow ? events(tomorrow, cfg.iqamahOffsets) : [])];
    const adhans = due(list, lastTick, now);
    for (const e of adhans) alert(e);
    // Maghrib's reminder can land on its Adhan: don't ring over the Adhan audio
    const quiet = adhans.some((e) => e.kind === "adhan") && cfg.sound === "full";
    for (const r of due(iqamahReminders(list, cfg.iqamahPopup), lastTick, now)) remind(r, quiet);
    render(now);
  }
  lastTick = now;
}

/** Only the Adhan alerts; the Iqamah is shown on the card instead (no notification). */
function alert(e: PrayerEvent) {
  if (cfg.muted || e.kind !== "adhan") return;
  notify(`${e.name} · Adhan`, `It's ${time12(e.at)}, time for ${e.name}.`);
  if (cfg.sound === "full") playAdhan();
}

/** The Iqamah pop-up on the side of the main screen, with a bell unless prayer alerts are silenced. */
function remind(r: IqamahReminder, quiet = false) {
  invoke("show_iqamah_popup", { name: r.name, iqamah: r.iqamah.getTime() }).catch((e) =>
    console.error("Iqamah pop-up failed", e),
  );
  if (!cfg.muted && !quiet && !audio) bell();
}

// ---------- drawing ----------
let listKey = "";

function render(now: Date) {
  if (!today) return;
  const v = view(today, tomorrow, cfg.iqamahOffsets, now);
  const tag = $("p-iqamah");
  const show = (cls: string, text: string) => {
    tag.hidden = false;
    tag.className = `tag ${cls}`;
    tag.textContent = text;
  };
  // between the Adhan and the Iqamah, the Iqamah countdown takes over the big number
  const focus = v.iqamah ?? v.next;
  const secs = focus ? (focus.at.getTime() - now.getTime()) / 1000 : Infinity;

  if (v.iqamah) {
    $("p-eyebrow").textContent = "Iqamah in";
    $("p-name").textContent = v.iqamah.name;
    $("p-at").textContent = `Iqamah ${time12(v.iqamah.at)}`;
    $("p-count").textContent = clock(secs);
    if (v.adhanNow) show("now", `${v.adhanNow.name} Adhan now`);
    else if (v.next) show("soft", `Next: ${v.next.name} ${time12(v.next.at)}`);
    else tag.hidden = true;
  } else if (v.next) {
    const isTomorrow = dayKey(v.next.at) !== dayKey(now);
    const off = cfg.iqamahOffsets[v.next.name] ?? 0;
    $("p-eyebrow").textContent = "Next prayer";
    $("p-name").textContent = v.next.name;
    $("p-at").textContent = time12(v.next.at) + (isTomorrow ? " tomorrow" : "");
    $("p-count").textContent = clock(secs);
    if (v.adhanNow) show("now", `${v.adhanNow.name} Adhan now`);
    else if (off > 0) show("soft", `Iqamah ${time12(new Date(v.next.at.getTime() + off * 60_000))}`);
    else tag.hidden = true;
  } else {
    $("p-eyebrow").textContent = "Next prayer";
    $("p-name").textContent = "Isha was the last";
    $("p-at").textContent = "";
    $("p-count").textContent = "--:--";
    tag.hidden = true;
  }
  // Iqamah only: amber in the last 5 minutes, light red in the last 2, bright red in the last one
  $("p-count").dataset.urgency = String(v.iqamah ? urgency(secs) : 0);

  // the list only changes when a prayer passes; during the Iqamah wait that prayer stays highlighted
  const nowHm = hhmm(now);
  const nextName = v.iqamah ? v.iqamah.name : v.next && dayKey(v.next.at) === today.date ? v.next.name : "";
  const key = `${today.date}|${nextName}|${today.times.filter((t) => t.time <= nowHm).length}`;
  if (key === listKey) return;
  listKey = key;
  $("p-list").innerHTML = today.times
    .map((t) => {
      const cls = [t.name === "Sunrise" ? "minor" : "", t.name === nextName ? "next" : t.time <= nowHm ? "past" : ""];
      return `<li class="${cls.join(" ").trim()}"><span>${esc(t.name)}</span><span>${esc(time12(t.time))}</span></li>`;
    })
    .join("");
}

function renderMeta() {
  if (!today) return;
  const parts = [today.location, today.method];
  if (today.stale) parts.push("offline, showing older times");
  $("p-loc").textContent = parts.filter(Boolean).join(" · ");
  const h = today.hijri;
  setHijri(h ? `${h.day} ${h.monthEn} ${h.year} AH` : "");
}

function renderMute() {
  const b = $<HTMLButtonElement>("p-mute");
  b.classList.toggle("on", !cfg.muted);
  b.classList.toggle("off", cfg.muted);
  b.setAttribute("aria-pressed", String(!cfg.muted));
  b.innerHTML = cfg.muted ? `${BELL_OFF}Silenced` : `${BELL}Sound on`;
  b.title = cfg.muted ? "Prayer alerts are silent. Click to turn sound back on." : "Click to silence prayer alerts";
}

function renderMode() {
  const file = $("p-file");
  file.hidden = cfg.sound !== "full";
  const name = cfg.adhanFile?.split(/[\\/]/).pop();
  file.textContent = name ? `♪ ${name}` : "Choose Adhan file";
  file.title = name ? `Full Adhan: ${cfg.adhanFile}. Click to change.` : "Using the 10-second cue. Click to pick the full Adhan.";
}

// ---------- full Adhan audio ----------
async function playAdhan() {
  stopAdhan();
  let src = "/sounds/adhan-cue.wav";
  if (cfg.adhanFile) {
    try {
      const bytes = await invoke<ArrayBuffer>("read_adhan_audio");
      audioUrl = URL.createObjectURL(new Blob([bytes]));
      src = audioUrl;
    } catch (e) {
      console.error("Adhan file unreadable, using the cue", e);
    }
  }
  const a = new Audio(src);
  audio = a;
  a.addEventListener("ended", stopAdhan);
  $("p-stop").hidden = false;
  $("p-test").hidden = true;
  a.play().catch((e) => {
    console.error("Adhan playback failed", e);
    stopAdhan();
  });
}

function stopAdhan() {
  audio?.pause();
  audio = null;
  if (audioUrl) URL.revokeObjectURL(audioUrl);
  audioUrl = null;
  $("p-stop").hidden = true;
  $("p-test").hidden = false;
}
