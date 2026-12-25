// Home card: the Tuya kettle, on/off + target temperature. Goes over the LAN through home.rs;
// the device lives in home.json. Below 96° "On" is a gentle run (heat, settle, top up in pulses)
// because the kettle's own thermometer lags and lets the water overshoot.
import { invoke } from "@tauri-apps/api/core";
import { $ } from "./util";

type Gentle = { phase: string; note: string; target: number; active: boolean; temp: number | null; heating: boolean };
type Kettle = {
  on: boolean;
  temp: number | null;
  target: number | null;
  status: string | null;
  min: number;
  max: number;
  gentle: Gentle | null;
};

const STEP = 5;
const BOIL_FROM = 96; // same as home.rs
const POWER = `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.8" stroke-linecap="round" aria-hidden="true"><path d="M12 3v8"/><path d="M6.6 6.6a8 8 0 1 0 10.8 0"/></svg>`;

let kettle: Kettle | null = null;
let target = 100; // what the stepper shows; sent after a short pause so +/+/+ is one command
let sendTimer = 0;
let pollTimer = 0;
let busy = false;

const working = (k: Kettle | null) => !!k && (k.on || !!k.gentle?.active);

export function initHome() {
  $("k-power").addEventListener("click", () => {
    if (!kettle || busy) return;
    send({ on: !working(kettle) });
  });
  $("k-down").addEventListener("click", () => nudge(-STEP));
  $("k-up").addEventListener("click", () => nudge(STEP));
  refresh();
}

/** Every 10 s when idle, every 2.5 s while it's heating or a gentle run is going. */
function schedule() {
  clearTimeout(pollTimer);
  pollTimer = window.setTimeout(refresh, working(kettle) ? 2500 : 10_000);
}

async function refresh() {
  if (!busy && !sendTimer) {
    try {
      show(await invoke<Kettle>("kettle_status"));
    } catch (e) {
      offline(String(e));
    }
  }
  schedule();
}

async function send(args: { on?: boolean; target?: number }) {
  busy = true;
  $<HTMLButtonElement>("k-power").disabled = true;
  try {
    show(await invoke<Kettle>("kettle_set", args));
  } catch (e) {
    offline(String(e));
  } finally {
    busy = false;
    $<HTMLButtonElement>("k-power").disabled = !kettle;
    schedule();
  }
}

function nudge(delta: number) {
  if (!kettle) return;
  target = Math.min(kettle.max, Math.max(kettle.min, target + delta));
  $("k-target").textContent = `${target}°`;
  clearTimeout(sendTimer);
  sendTimer = window.setTimeout(() => {
    sendTimer = 0;
    send({ target });
  }, 700);
}

function show(k: Kettle) {
  kettle = k;
  if (!sendTimer && k.target != null) target = k.target;
  const g = k.gentle;
  const busyNow = working(k);
  const row = $("k-row");
  row.classList.remove("offline");
  row.classList.toggle("on", busyNow);
  row.dataset.phase = g?.phase ?? "";
  $("k-temp").textContent = k.temp != null ? `${k.temp}°` : "–";
  $("k-target").textContent = `${target}°`;
  const state = $("k-state");
  state.textContent = g ? g.note : k.on ? `Boiling to ${k.target ?? target}°` : statusText(k.status);
  state.title = g?.active ? "Gentle heat: switches off early, lets the reading settle, then tops up in short pulses" : "";
  const power = $<HTMLButtonElement>("k-power");
  power.disabled = busy;
  power.innerHTML = `${POWER}${busyNow ? "Stop" : "On"}`;
  power.className = `btn ${busyNow ? "danger" : "primary"} k-power`;
  power.title = busyNow
    ? "Switch the kettle off"
    : target < BOIL_FROM
      ? `Gentle heat to ${target}°C (no overshoot)`
      : "Boil";
}

function statusText(s: string | null) {
  if (!s || s === "standby") return "Off";
  return s.replace(/_/g, " ").replace(/^\w/, (c) => c.toUpperCase());
}

function offline(err: string) {
  kettle = null;
  const row = $("k-row");
  row.classList.add("offline");
  row.classList.remove("on");
  $("k-temp").textContent = "–";
  $("k-state").textContent = "Can't reach the kettle";
  $("k-state").title = err;
  $<HTMLButtonElement>("k-power").disabled = true;
}
