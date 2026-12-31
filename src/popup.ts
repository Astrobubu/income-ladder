// The Iqamah pop-up window. The dashboard creates it (and plays the sound); this page only shows
// the countdown, and closes itself a minute after the Iqamah or when dismissed.
import "@fontsource/fredoka/500.css";
import "@fontsource/fredoka/600.css";
import "@fontsource/fredoka/700.css";
import { invoke } from "@tauri-apps/api/core";
import { urgency } from "./prayerTimes";
import { $, applyTheme, clock, everySecond, time12 } from "./util";

declare global {
  interface Window {
    __IQAMAH__?: { name: string; iqamah: number };
  }
}

const data = window.__IQAMAH__ ?? { name: "Asr", iqamah: Date.now() + 5 * 60_000 };
const iqamah = new Date(data.iqamah);
const close = () => invoke("close_iqamah_popup");

applyTheme();
document.addEventListener("contextmenu", (e) => e.preventDefault());
$("pop-close").addEventListener("click", () => {
  $("pop").classList.remove("in");
  setTimeout(close, 250);
});
$("pop-name").textContent = data.name;
$("pop-at").textContent = `Iqamah at ${time12(iqamah)}`;

function render(now: Date) {
  const secs = (iqamah.getTime() - now.getTime()) / 1000;
  if (secs <= -60) return close();
  const count = $("pop-count");
  if (secs <= 0) {
    $("pop-eyebrow").textContent = "Iqamah";
    count.textContent = "Now";
    count.dataset.urgency = "3";
    return;
  }
  count.textContent = clock(secs);
  count.dataset.urgency = String(urgency(secs));
}
render(new Date());
everySecond(render);

// slide in once the fonts are ready, so the card doesn't jump while it moves
document.fonts.ready.then(() => requestAnimationFrame(() => $("pop").classList.add("in")));
