// Pomodoro state machine. Pure functions over a plain object (no DOM), so it can be unit tested
// and saved as JSON. Times are epoch milliseconds.

export type Phase = "focus" | "short" | "long";
/** Minutes, plus how many focus sessions come before a long break. */
export type Lengths = { focus: number; shortBreak: number; longBreak: number; longEvery: number };

export type Pomo = {
  phase: Phase;
  running: boolean;
  /** when the running phase ends */
  endsAt: number | null;
  /** time left while paused or not started */
  left: number;
  /** full length of the current phase, for the ring */
  total: number;
  /** focus sessions finished since the last long break */
  doneInRound: number;
  /** "YYYY-MM-DD" that the two counters below belong to */
  day: string;
  sessions: number;
  focusMin: number;
};

export const PHASE_LABEL: Record<Phase, string> = { focus: "Focus", short: "Short break", long: "Long break" };

export function phaseMs(phase: Phase, len: Lengths): number {
  const min = phase === "focus" ? len.focus : phase === "short" ? len.shortBreak : len.longBreak;
  return min * 60_000;
}

export function fresh(len: Lengths, day: string): Pomo {
  const ms = phaseMs("focus", len);
  return { phase: "focus", running: false, endsAt: null, left: ms, total: ms, doneInRound: 0, day, sessions: 0, focusMin: 0 };
}

export function remaining(p: Pomo, now: number): number {
  return p.running && p.endsAt !== null ? Math.max(0, p.endsAt - now) : p.left;
}

/** Untouched = not running and nothing used up yet. */
export const untouched = (p: Pomo) => !p.running && p.left === p.total;

export function start(p: Pomo, now: number): Pomo {
  return p.running ? p : { ...p, running: true, endsAt: now + p.left };
}

export function pause(p: Pomo, now: number): Pomo {
  return p.running ? { ...p, running: false, endsAt: null, left: remaining(p, now) } : p;
}

export function reset(p: Pomo, len: Lengths): Pomo {
  const ms = phaseMs(p.phase, len);
  return { ...p, running: false, endsAt: null, left: ms, total: ms };
}

/** New lengths only touch a phase that hasn't started yet; a paused one keeps its time. */
export function applyLengths(p: Pomo, len: Lengths): Pomo {
  return untouched(p) ? reset(p, len) : p;
}

/** Counters start again on a new day. */
export function rollDay(p: Pomo, day: string): Pomo {
  return p.day === day ? p : { ...p, day, sessions: 0, focusMin: 0, doneInRound: 0 };
}

/**
 * Go to the phase after this one, stopped. `completed` = it ran out (counts toward today's
 * totals and the round); false = skipped.
 */
export function advance(p: Pomo, len: Lengths, completed: boolean, day: string): Pomo {
  let q = rollDay(p, day);
  let next: Phase;
  if (q.phase === "focus") {
    if (completed) {
      q = { ...q, sessions: q.sessions + 1, focusMin: q.focusMin + Math.round(q.total / 60_000), doneInRound: q.doneInRound + 1 };
    }
    next = completed && q.doneInRound >= len.longEvery ? "long" : "short";
  } else {
    next = "focus";
    if (q.phase === "long") q = { ...q, doneInRound: 0 };
  }
  const ms = phaseMs(next, len);
  return { ...q, phase: next, running: false, endsAt: null, left: ms, total: ms };
}

/** Call every second. Returns the new state and the phase that just ran out, if one did. */
export function tick(p: Pomo, len: Lengths, now: number, day: string): { state: Pomo; finished: Phase | null } {
  if (p.running && remaining(p, now) <= 0) return { state: advance(p, len, true, day), finished: p.phase };
  return { state: p.running ? p : rollDay(p, day), finished: null };
}

/** Accept a saved state only if it has the right shape. */
export function parse(text: string | null, len: Lengths, day: string): Pomo {
  try {
    const p = JSON.parse(text ?? "") as Pomo;
    const ok =
      ["focus", "short", "long"].includes(p.phase) &&
      typeof p.running === "boolean" &&
      [p.left, p.total, p.doneInRound, p.sessions, p.focusMin].every((n) => typeof n === "number" && Number.isFinite(n)) &&
      typeof p.day === "string";
    if (ok) return rollDay(p, day);
  } catch {
    // fall through
  }
  return fresh(len, day);
}
