import { describe, expect, it } from "vitest";
import { athkar, sessionAt, sessionFor } from "./athkar";
import type { PrayerTime } from "./prayerTimes";

const TIMES: PrayerTime[] = [
  { name: "Fajr", time: "05:04" },
  { name: "Sunrise", time: "06:22" },
  { name: "Dhuhr", time: "12:06" },
  { name: "Asr", time: "15:19" },
  { name: "Maghrib", time: "17:46" },
  { name: "Isha", time: "19:01" },
];

describe("athkar lists", () => {
  it("follows the desktop app's order: 24 each, morning has ilm, evening has kalimat", () => {
    const m = athkar("morning").map((d) => d.id);
    const e = athkar("evening").map((d) => d.id);
    expect(m).toHaveLength(24);
    expect(e).toHaveLength(24);
    expect(m.slice(0, 4)).toEqual(["kursi", "fitrah", "radhitu", "ilm"]);
    expect(e.slice(0, 4)).toEqual(["kursi", "fitrah", "radhitu", "bika"]);
    expect(m).not.toContain("kalimat");
    expect(e).not.toContain("ilm");
    expect(e[11]).toBe("kalimat");
    expect(m[m.length - 1]).toBe("baqiyat");
    expect(new Set(m).size).toBe(m.length);
    expect(new Set(e).size).toBe(e.length);
  });

  it("uses the evening wording in the evening", () => {
    const m = athkar("morning").find((d) => d.id === "mulk")!;
    const e = athkar("evening").find((d) => d.id === "mulk")!;
    expect(m.ar.startsWith("أَصْبَحْنَا")).toBe(true);
    expect(e.ar.startsWith("أَمْسَيْنَا")).toBe(true);
  });

  it("every dhikr has text", () => {
    for (const d of [...athkar("morning"), ...athkar("evening")]) expect(d.ar.length).toBeGreaterThan(5);
  });
});

describe("sessionAt", () => {
  it("morning is Fajr to Dhuhr, evening Asr to Isha", () => {
    expect(sessionAt(TIMES, "05:03")).toBe(null);
    expect(sessionAt(TIMES, "05:04")).toBe("morning");
    expect(sessionAt(TIMES, "12:05")).toBe("morning");
    expect(sessionAt(TIMES, "12:06")).toBe(null);
    expect(sessionAt(TIMES, "15:19")).toBe("evening");
    expect(sessionAt(TIMES, "19:00")).toBe("evening");
    expect(sessionAt(TIMES, "19:01")).toBe(null);
  });

  it("falls back to rough times before the prayer times load", () => {
    expect(sessionAt(null, "06:00")).toBe("morning");
    expect(sessionAt(null, "16:00")).toBe("evening");
    expect(sessionAt(null, "23:00")).toBe(null);
  });
});

describe("sessionFor", () => {
  it("shows the current session, or the next one between them", () => {
    expect(sessionFor(TIMES, "07:00")).toBe("morning");
    expect(sessionFor(TIMES, "13:00")).toBe("evening");
    expect(sessionFor(TIMES, "16:00")).toBe("evening");
    expect(sessionFor(TIMES, "21:00")).toBe("morning");
    expect(sessionFor(TIMES, "02:00")).toBe("morning");
  });
});
