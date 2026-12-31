// AI usage card: Claude and Codex limits left, from the Rust side (quota.rs).
import { invoke } from "@tauri-apps/api/core";
import { CLAUDE_LOGO, CODEX_LOGO } from "./logos";
import { $, addDays, dayKey, esc, everySecond, roughly, time12, type Settings } from "./util";

type UsageWindow = { label: string; percentRemaining: number; resetsAt: string | null; windowMinutes: number | null };
type ProviderUsage = {
  id: string;
  name: string;
  account: string | null; // set when there are several Claude accounts
  inUse: boolean;
  state: "fresh" | "stale" | "unavailable" | "signedOut";
  session: UsageWindow | null;
  weekly: UsageWindow | null;
  updatedAt: string | null;
  detail: string | null;
};

type Provider = { id: string; name: string; account: string | null };
const LOGOS: Record<string, string> = { claude: CLAUDE_LOGO, codex: CODEX_LOGO };
// shown until the first answer; after that the list follows the accounts that came back
let providers: Provider[] = [
  { id: "claude", name: "Claude", account: null },
  { id: "codex", name: "Codex", account: null },
];
const ROWS = [
  { key: "session", label: "5-hour" },
  { key: "weekly", label: "Weekly" },
] as const;
const LOW = 20; // % left that turns the bar orange

let data: ProviderUsage[] = [];
let busy = false;
let failure = "";

function build() {
  $("q-list").classList.toggle("compact", providers.length > 2);
  $("q-list").innerHTML = providers.map((p) => {
    const kind = p.id.split(":")[0];
    return `
    <div class="q-prov" data-id="${esc(p.id)}">
      <div class="q-head">
        <span class="q-badge ${kind}">${LOGOS[kind]}</span>
        <span class="q-name">${esc(p.name)}</span>
        ${p.account ? `<span class="q-acc">${esc(p.account)}</span>` : ""}
        <span class="q-state"></span>
      </div>
      ${ROWS.map(
        (r) => `
        <div class="q-row" data-w="${r.key}">
          <div class="q-row-top"><span>${r.label}</span><span class="q-val"></span></div>
          <div class="q-bar"><div class="q-fill"></div></div>
          <div class="q-reset"><span class="q-in"></span><span class="q-at"></span></div>
        </div>`,
      ).join("")}
      <div class="q-msg" hidden></div>
    </div>`;
  }).join("");
}

export function initQuota(settings: Settings) {
  build();
  $("q-refresh").addEventListener("click", refresh);
  refresh();
  setInterval(refresh, Math.max(1, settings.quota.refreshMinutes) * 60_000);
  // reset times read "in 2h 14m", so redraw once a minute
  everySecond((now) => now.getSeconds() === 0 && render());
}

async function refresh() {
  if (busy) return;
  busy = true;
  $<HTMLButtonElement>("q-refresh").disabled = true;
  try {
    data = await invoke<ProviderUsage[]>("get_quota");
    failure = "";
    const key = (list: Provider[]) => JSON.stringify(list.map((p) => [p.id, p.account]));
    if (key(data) !== key(providers)) {
      providers = data.map(({ id, name, account }) => ({ id, name, account }));
      build();
    }
  } catch (e) {
    failure = String(e);
  } finally {
    busy = false;
    $<HTMLButtonElement>("q-refresh").disabled = false;
    render();
  }
}

function render() {
  const fresh = data.map((d) => d.updatedAt).filter(Boolean).sort().pop();
  $("q-updated").textContent = fresh ? `Updated ${time12(new Date(fresh))}` : "";

  for (const meta of providers) {
    const box = document.querySelector<HTMLElement>(`.q-prov[data-id="${meta.id}"]`)!;
    const d = data.find((x) => x.id === meta.id);
    const state = box.querySelector<HTMLElement>(".q-state")!;
    const msg = box.querySelector<HTMLElement>(".q-msg")!;

    const text = !d
      ? failure
        ? "Unavailable"
        : "Loading…"
      : d.state === "fresh"
        ? d.inUse
          ? "In use"
          : ""
        : d.state === "stale"
          ? "Last known"
          : d.state === "signedOut"
            ? "Signed out"
            : "Unavailable";
    state.textContent = text;
    state.classList.toggle("bad", !!d && d.state !== "fresh");
    state.title = d?.detail ?? failure;

    const hasData = !!d && (d.session || d.weekly);
    msg.hidden = !!hasData || (!d && !failure);
    msg.innerHTML = esc(d?.detail ?? failure);

    for (const r of ROWS) {
      const row = box.querySelector<HTMLElement>(`.q-row[data-w="${r.key}"]`)!;
      const w = d?.[r.key] ?? null;
      row.hidden = !w;
      if (!w) continue;
      const pct = Math.round(Math.min(100, Math.max(0, w.percentRemaining)));
      const fill = row.querySelector<HTMLElement>(".q-fill")!;
      fill.style.width = `${pct}%`;
      fill.classList.toggle("low", pct < LOW);
      fill.classList.toggle("empty", pct === 0);
      row.querySelector(".q-val")!.innerHTML = `<b>${pct}%</b> left`;
      const reset = resetText(w.resetsAt);
      row.querySelector(".q-in")!.innerHTML = reset.in;
      row.querySelector(".q-at")!.textContent = reset.at;
    }
  }
}

/** "Resets in 4d 15h" (HTML) and when: "today 16:39", "tomorrow 03:59" or "Sun 03:59". */
function resetText(iso: string | null): { in: string; at: string } {
  if (!iso) return { in: "No reset time", at: "" };
  const at = new Date(iso);
  const ms = at.getTime() - Date.now();
  if (ms <= 0) return { in: "Resetting now", at: "" };
  const now = new Date();
  const day =
    dayKey(at) === dayKey(now)
      ? "today"
      : dayKey(at) === dayKey(addDays(now, 1))
        ? "tomorrow"
        : at.toLocaleDateString("en-GB", { weekday: "short" });
  return { in: `Resets in <b>${esc(roughly(ms))}</b>`, at: `${day} ${time12(at)}` };
}
