// Home card: the Tuya kettle, on/off + target temperature. Goes over the LAN through home.rs;
// the device lives in home.json. The kettle heats to its own target and stops by itself.
import { invoke } from "@tauri-apps/api/core";
import { $ } from "./util";

type Kettle = {
  on: boolean;
  temp: number | null;
  target: number | null;
  status: string | null;
  min: number;
  max: number;
};

const STEP = 5;
const POWER = `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.8" stroke-linecap="round" aria-hidden="true"><path d="M12 3v8"/><path d="M6.6 6.6a8 8 0 1 0 10.8 0"/></svg>`;

let kettle: Kettle | null = null;
let target = 100; // what the stepper shows; sent after a short pause so +/+/+ is one command
let sendTimer = 0;
let pollTimer = 0;
let busy = false;

export function initHome() {
  $("k-power").addEventListener("click", () => {
    if (!kettle || busy) return;
    send({ on: !kettle.on });
  });
  $("k-down").addEventListener("click", () => nudge(-STEP));
  $("k-up").addEventListener("click", () => nudge(STEP));
  refresh();
}

/** Every 10 s when idle, every 2.5 s while it's on. */
function schedule() {
  clearTimeout(pollTimer);
  pollTimer = window.setTimeout(refresh, kettle?.on ? 2500 : 10_000);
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
  const row = $("k-row");
  row.classList.remove("offline");
  row.classList.toggle("on", k.on);
  $("k-temp").textContent = k.temp != null ? `${k.temp}°` : "–";
  $("k-target").textContent = `${target}°`;
  const state = $("k-state");
  const heating = `Heating to ${target}°`;
  state.textContent = !k.on ? statusText(k.status) : k.status === "warm" ? "Keeping warm" : heating;
  state.title = "";
  const power = $<HTMLButtonElement>("k-power");
  power.disabled = busy;
  power.innerHTML = `${POWER}${k.on ? "Stop" : "On"}`;
  power.className = `btn ${k.on ? "danger" : "primary"} k-power`;
  power.title = k.on ? "Switch the kettle off" : "Switch the kettle on";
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
