import { describe, expect, it } from "vitest";
import { at, due, events, iqamahReminders, urgency, view, type PrayerDay } from "./prayerTimes";

const day = (date: string): PrayerDay => ({
  date,
  location: "Dubai, United Arab Emirates",
  method: "Dubai (experimental)",
  hijri: null,
  fromCache: false,
  stale: false,
  times: [
    { name: "Fajr", time: "05:02" },
    { name: "Sunrise", time: "06:20" },
    { name: "Dhuhr", time: "12:07" },
    { name: "Asr", time: "15:22" },
    { name: "Maghrib", time: "17:50" },
    { name: "Isha", time: "19:05" },
  ],
});
const today = day("2026-10-20");
const tomorrow = day("2026-10-21");
const offsets = { Fajr: 25, Dhuhr: 20, Asr: 20, Maghrib: 5, Isha: 20 };
const t = (s: string) => at("2026-10-20", s);

describe("events", () => {
  it("skips Sunrise and adds Iqamah after each Adhan", () => {
    const list = events(today, offsets);
    expect(list.filter((e) => e.kind === "adhan").map((e) => e.name)).toEqual(["Fajr", "Dhuhr", "Asr", "Maghrib", "Isha"]);
    const dhuhrIqamah = list.find((e) => e.kind === "iqamah" && e.name === "Dhuhr")!;
    expect(dhuhrIqamah.at).toEqual(t("12:27"));
  });

  it("leaves out an Iqamah with a 0 offset", () => {
    expect(events(today, { ...offsets, Maghrib: 0 }).some((e) => e.kind === "iqamah" && e.name === "Maghrib")).toBe(false);
  });
});

describe("view", () => {
  it("points at the next Adhan", () => {
    const v = view(today, tomorrow, offsets, t("13:00"));
    expect(v.next?.name).toBe("Asr");
    expect(v.iqamah).toBeNull();
  });

  it("counts down to Iqamah after the Adhan", () => {
    const v = view(today, tomorrow, offsets, t("12:10"));
    expect(v.next?.name).toBe("Asr");
    expect(v.iqamah?.name).toBe("Dhuhr");
    expect(v.iqamah?.at).toEqual(t("12:27"));
  });

  it("flags the Adhan for its first minute", () => {
    expect(view(today, tomorrow, offsets, new Date(t("15:22").getTime() + 30_000)).adhanNow?.name).toBe("Asr");
    expect(view(today, tomorrow, offsets, t("15:24")).adhanNow).toBeNull();
  });

  it("rolls over to tomorrow's Fajr after Isha", () => {
    const v = view(today, tomorrow, offsets, t("21:00"));
    expect(v.next?.name).toBe("Fajr");
    expect(v.next?.at).toEqual(at("2026-10-21", "05:02"));
  });

  it("has no next prayer after Isha when tomorrow isn't loaded", () => {
    expect(view(today, null, offsets, t("21:00")).next).toBeNull();
  });
});

describe("urgency", () => {
  it("steps up over the last 5 minutes", () => {
    expect(urgency(301)).toBe(0);
    expect(urgency(300)).toBe(1);
    expect(urgency(121)).toBe(1);
    expect(urgency(120)).toBe(2);
    expect(urgency(61)).toBe(2);
    expect(urgency(60)).toBe(3);
    expect(urgency(0)).toBe(3);
  });
});

describe("due", () => {
  const list = events(today, offsets);
  it("fires an event once as the clock passes it", () => {
    expect(due(list, new Date(t("15:22").getTime() - 1000), t("15:22")).map((e) => e.name)).toEqual(["Asr"]);
    expect(due(list, t("15:22"), new Date(t("15:22").getTime() + 1000))).toEqual([]);
  });

  it("doesn't replay what was missed during sleep", () => {
    expect(due(list, t("11:00"), t("16:00"))).toEqual([]);
  });

  it("still fires when the tick was a little late", () => {
    expect(due(list, t("15:21"), new Date(t("15:22").getTime() + 40_000)).map((e) => e.name)).toEqual(["Asr"]);
  });
});

describe("iqamahReminders", () => {
  it("pops up the lead time before each Iqamah", () => {
    const list = iqamahReminders(events(today, offsets), 5);
    expect(list.map((r) => r.name)).toEqual(["Fajr", "Dhuhr", "Asr", "Maghrib", "Isha"]);
    const dhuhr = list.find((r) => r.name === "Dhuhr")!;
    expect(dhuhr.at).toEqual(t("12:22"));
    expect(dhuhr.iqamah).toEqual(t("12:27"));
  });

  it("never pops up before the Adhan", () => {
    const list = iqamahReminders(events(today, { ...offsets, Maghrib: 3 }), 5);
    const maghrib = list.find((r) => r.name === "Maghrib")!;
    expect(maghrib.at).toEqual(t("17:50"));
    expect(maghrib.iqamah).toEqual(t("17:53"));
  });

  it("is off at 0 and skips prayers without an Iqamah", () => {
    expect(iqamahReminders(events(today, offsets), 0)).toEqual([]);
    const list = iqamahReminders(events(today, { ...offsets, Asr: 0 }), 10);
    expect(list.map((r) => r.name)).not.toContain("Asr");
  });

  it("works with due() like the Adhan events", () => {
    const list = iqamahReminders(events(today, offsets), 10);
    expect(due(list, t("12:16"), new Date(t("12:17").getTime() + 1000)).map((r) => r.name)).toEqual(["Dhuhr"]);
  });
});
