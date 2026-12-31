// Meeting recorder card. The recorder is the Python app running headless; we talk to its local API.
import { invoke } from "@tauri-apps/api/core";
import { $, clock, dayKey, esc, everySecond, time12, type Settings } from "./util";

type Meeting = { id: string; title: string; when: string; durationSec: number | null; status: string; hasSummary: boolean };
type Status = {
  state: "idle" | "recording" | "stopping" | "processing";
  autoRecord: boolean;
  callApps: string[];
  recording: { mode: "audio" | "screen"; label: string; auto: boolean; elapsed: number } | null;
  progress: string | null;
  warning: string | null;
  meetings: Meeting[];
};

let base = "";
let status: Status | null = null;
let fetchedAt = 0; // performance.now() of the last good status
let lastEnsure = 0;
let pollTimer = 0;
let note = ""; // last error from a button press
let listKey = "";

export function initRecorder(settings: Settings) {
  base = `http://127.0.0.1:${settings.recorder.port}`;
  $("rec-audio").addEventListener("click", () => post("/api/start", { mode: "audio" }));
  $("rec-screen").addEventListener("click", () => post("/api/start", { mode: "screen" }));
  $("rec-stop").addEventListener("click", () => post("/api/stop"));
  $<HTMLButtonElement>("rec-discard").addEventListener("click", (e) =>
    twoStep(e.currentTarget as HTMLButtonElement, "Click again to discard", () => post("/api/discard")),
  );
  $<HTMLInputElement>("rec-auto").addEventListener("change", (e) =>
    post("/api/auto", { enabled: (e.target as HTMLInputElement).checked }),
  );
  $("rec-show").addEventListener("click", () => post("/api/show"));
  $("rec-settings").addEventListener("click", () => post("/api/settings"));
  $("rec-list").addEventListener("click", (e) => {
    const b = (e.target as HTMLElement).closest<HTMLButtonElement>("button[data-act]");
    if (!b) return;
    const send = () => post(`/api/${b.dataset.act}`, { id: b.dataset.id });
    if (b.dataset.act === "delete") twoStep(b, "Sure?", send);
    else send();
  });
  poll();
  everySecond(renderTimer);
}

/** First click arms the button for 4 s (label changes), the second one runs it. No modal dialogs. */
function twoStep(b: HTMLButtonElement, prompt: string, run: () => void) {
  if (b.classList.contains("armed")) {
    b.classList.remove("armed");
    run();
    return;
  }
  const label = b.textContent;
  b.classList.add("armed");
  b.textContent = prompt;
  setTimeout(() => {
    if (!b.classList.contains("armed")) return;
    b.classList.remove("armed");
    b.textContent = label;
  }, 4000);
}

async function poll() {
  clearTimeout(pollTimer);
  try {
    const r = await fetch(`${base}/api/status`, { cache: "no-store" });
    status = (await r.json()) as Status;
    fetchedAt = performance.now();
  } catch {
    status = null;
    // not running: start it (at most every 20 s while it boots)
    if (Date.now() - lastEnsure > 20_000) {
      lastEnsure = Date.now();
      invoke<boolean>("recorder_ensure").catch((e) => (note = String(e)));
    }
  }
  render();
  const busy = status && status.state !== "idle";
  pollTimer = window.setTimeout(poll, busy ? 2000 : 5000);
}

async function post(path: string, body: object = {}) {
  note = "";
  try {
    const r = await fetch(base + path, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    });
    const j = (await r.json()) as { ok: boolean; error?: string };
    if (!j.ok) note = j.error ?? "Something went wrong";
  } catch {
    note = "The recorder isn't answering";
  }
  poll();
}

function render() {
  const dot = $("rec-dot");
  const s = status;
  const recording = s?.state === "recording";
  dot.className = `rec-dot ${!s ? "offline" : recording ? "recording" : s.state === "idle" ? "" : "busy"}`;

  let title: string;
  let detail: string;
  if (!s) {
    title = "Recorder offline";
    detail = note || "Starting it in the background…";
  } else if (recording) {
    title = s.recording?.mode === "screen" ? "Recording screen" : "Recording";
    detail = [s.recording?.label, s.recording?.auto ? "started automatically" : ""].filter(Boolean).join(" · ");
  } else if (s.state === "stopping") {
    title = "Saving…";
    detail = "";
  } else if (s.state === "processing") {
    title = "Processing…";
    detail = s.progress ?? "Transcribing and summarising";
  } else {
    title = "Idle";
    detail = s.callApps.length
      ? `Meeting detected: ${s.callApps.join(", ")}`
      : s.autoRecord
        ? "Waiting for a meeting (Meet, Zoom, Teams…)"
        : "Auto-record is off";
  }
  const problem = note || s?.warning || "";
  $("rec-status").textContent = title;
  const d = $("rec-detail");
  d.textContent = problem || detail;
  d.classList.toggle("bad", !!problem);

  const stopping = s?.state === "stopping";
  $("rec-audio").hidden = recording;
  $("rec-screen").hidden = recording;
  $("rec-stop").hidden = !recording;
  $("rec-discard").hidden = !recording;
  for (const id of ["rec-audio", "rec-screen", "rec-stop", "rec-discard"]) $<HTMLButtonElement>(id).disabled = !s || stopping;
  const auto = $<HTMLInputElement>("rec-auto");
  auto.disabled = !s;
  if (s) auto.checked = s.autoRecord;

  renderTimer();
  renderList(s?.meetings ?? null);
}

function renderTimer() {
  const r = status?.state === "recording" ? status.recording : null;
  $("rec-timer").textContent = r ? clock(r.elapsed + (performance.now() - fetchedAt) / 1000) : "";
}

function renderList(meetings: Meeting[] | null) {
  const key = JSON.stringify(meetings);
  if (key === listKey) return;
  listKey = key;
  const ul = $("rec-list");
  if (!meetings) {
    ul.innerHTML = "";
    return;
  }
  if (!meetings.length) {
    ul.innerHTML = `<li class="empty">No meetings recorded yet.</li>`;
    return;
  }
  ul.innerHTML = meetings
    .slice(0, 6)
    .map((m) => {
      const id = esc(m.id);
      const notes = m.hasSummary ? `<button class="link" type="button" data-act="notes" data-id="${id}">Notes</button>` : "";
      // "done" is the normal end state, so only other states get a label
      const state = m.status === "done" ? "" : `<small class="${m.status === "error" ? "error" : ""}">${esc(m.status)}</small>`;
      return `<li>
        <span class="r-when">${esc(whenText(m.when))}</span>
        <span class="r-title" title="${esc(m.title)}">${esc(m.title)}${state}</span>
        <span class="r-len">${m.durationSec == null ? "–" : clock(m.durationSec)}</span>
        <span class="r-actions">${notes}<button class="link" type="button" data-act="open" data-id="${id}">Folder</button><button class="link del" type="button" data-act="delete" data-id="${id}" title="Move to the Recycle Bin">Delete</button></span>
      </li>`;
    })
    .join("");
}

function whenText(iso: string) {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  const today = new Date();
  const yesterday = new Date(today);
  yesterday.setDate(today.getDate() - 1);
  if (dayKey(d) === dayKey(today)) return `Today ${time12(d)}`;
  if (dayKey(d) === dayKey(yesterday)) return `Yesterday ${time12(d)}`;
  return `${d.toLocaleDateString("en-GB", { weekday: "short", day: "numeric", month: "short" })}`;
}
