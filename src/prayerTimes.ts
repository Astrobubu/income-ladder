// Prayer schedule maths. No DOM here, so it can be unit tested.

export type PrayerTime = { name: string; time: string };
export type Hijri = { day: number; monthEn: string; monthAr: string; year: number };
export type PrayerDay = {
  date: string;
  location: string;
  method: string;
  hijri: Hijri | null;
  times: PrayerTime[];
  fromCache: boolean;
  stale: boolean;
};

/** The five prayers that get an Adhan (Sunrise is shown but not announced). */
export const PRAYERS = ["Fajr", "Dhuhr", "Asr", "Maghrib", "Isha"];

/** Local Date for "YYYY-MM-DD" + "HH:MM". */
export function at(date: string, time: string): Date {
  const [y, mo, d] = date.split("-").map(Number);
  const [h, mi] = time.split(":").map(Number);
  return new Date(y, mo - 1, d, h, mi, 0, 0);
}

export type PrayerEvent = { kind: "adhan" | "iqamah"; name: string; at: Date };

/** Adhan and Iqamah moments for one day, in time order. */
export function events(day: PrayerDay, iqamahOffsets: Record<string, number>): PrayerEvent[] {
  const out: PrayerEvent[] = [];
  for (const t of day.times) {
    if (!PRAYERS.includes(t.name)) continue;
    const adhan = at(day.date, t.time);
    out.push({ kind: "adhan", name: t.name, at: adhan });
    const off = iqamahOffsets[t.name] ?? 0;
    if (off > 0) out.push({ kind: "iqamah", name: t.name, at: new Date(adhan.getTime() + off * 60_000) });
  }
  return out.sort((a, b) => a.at.getTime() - b.at.getTime());
}

/**
 * Events that fell in (since, now]. Ones more than `maxLateMs` old are dropped, so waking the PC
 * from sleep doesn't replay every Adhan it slept through.
 */
export function due<T extends { at: Date }>(list: T[], since: Date, now: Date, maxLateMs = 120_000): T[] {
  return list.filter((e) => e.at > since && e.at <= now && now.getTime() - e.at.getTime() <= maxLateMs);
}

export type IqamahReminder = { name: string; at: Date; iqamah: Date };

/**
 * When the Iqamah pop-up shows: `leadMin` before each Iqamah, but never before that prayer's Adhan
 * (Maghrib's Iqamah is often only a few minutes after it). `leadMin` 0 turns them off.
 */
export function iqamahReminders(list: PrayerEvent[], leadMin: number): IqamahReminder[] {
  if (leadMin <= 0) return [];
  const out: IqamahReminder[] = [];
  for (const e of list) {
    if (e.kind !== "iqamah") continue;
    const adhan = list.find((a) => a.kind === "adhan" && a.name === e.name && a.at <= e.at && e.at.getTime() - a.at.getTime() < 3 * 3600_000);
    const at = new Date(Math.max(e.at.getTime() - leadMin * 60_000, adhan ? adhan.at.getTime() : -Infinity));
    out.push({ name: e.name, at, iqamah: e.at });
  }
  return out;
}

/** How close a countdown is to zero: 0 calm, 1 within 5 min, 2 within 2 min, 3 the last minute. */
export function urgency(secondsLeft: number): 0 | 1 | 2 | 3 {
  if (secondsLeft <= 60) return 3;
  if (secondsLeft <= 120) return 2;
  if (secondsLeft <= 300) return 1;
  return 0;
}

export type PrayerView = {
  /** next Adhan, possibly tomorrow's Fajr */
  next: PrayerEvent | null;
  /** an Adhan has passed and its Iqamah hasn't come yet */
  iqamah: PrayerEvent | null;
  /** the Adhan that went off within the last `adhanNowMs` */
  adhanNow: PrayerEvent | null;
};

export function view(
  today: PrayerDay,
  tomorrow: PrayerDay | null,
  iqamahOffsets: Record<string, number>,
  now: Date,
  adhanNowMs = 60_000,
): PrayerView {
  const list = [...events(today, iqamahOffsets), ...(tomorrow ? events(tomorrow, iqamahOffsets) : [])];
  const next = list.find((e) => e.kind === "adhan" && e.at > now) ?? null;
  const pastAdhans = list.filter((e) => e.kind === "adhan" && e.at <= now);
  const last = pastAdhans[pastAdhans.length - 1] ?? null;
  // the Iqamah that belongs to the Adhan that just happened (never tomorrow's one of the same name)
  const off = last ? iqamahOffsets[last.name] ?? 0 : 0;
  const iqamahAt = last && off > 0 ? new Date(last.at.getTime() + off * 60_000) : null;
  const iqamah = last && iqamahAt && iqamahAt > now ? { kind: "iqamah" as const, name: last.name, at: iqamahAt } : null;
  const adhanNow = last && now.getTime() - last.at.getTime() < adhanNowMs ? last : null;
  return { next, iqamah, adhanNow };
}
