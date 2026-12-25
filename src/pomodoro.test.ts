import { describe, expect, it } from "vitest";
import { advance, applyLengths, fresh, parse, pause, remaining, reset, start, tick, type Lengths } from "./pomodoro";

const len: Lengths = { focus: 25, shortBreak: 5, longBreak: 15, longEvery: 4 };
const DAY = "2026-10-20";
const MIN = 60_000;

describe("timer", () => {
  it("starts, pauses and resumes without losing time", () => {
    let p = start(fresh(len, DAY), 0);
    expect(remaining(p, 10 * MIN)).toBe(15 * MIN);
    p = pause(p, 10 * MIN);
    expect(p.running).toBe(false);
    expect(remaining(p, 99 * MIN)).toBe(15 * MIN); // paused: time stands still
    p = start(p, 100 * MIN);
    expect(remaining(p, 105 * MIN)).toBe(10 * MIN);
  });

  it("reset puts the phase back to full", () => {
    const p = reset(pause(start(fresh(len, DAY), 0), 5 * MIN), len);
    expect(p.left).toBe(25 * MIN);
    expect(p.running).toBe(false);
  });
});

describe("phases", () => {
  it("a finished focus counts and leads to a short break that waits for Start", () => {
    const p = start(fresh(len, DAY), 0);
    const { state, finished } = tick(p, len, 25 * MIN, DAY);
    expect(finished).toBe("focus");
    expect(state.phase).toBe("short");
    expect(state.running).toBe(false);
    expect(state.left).toBe(5 * MIN);
    expect(state.sessions).toBe(1);
    expect(state.focusMin).toBe(25);
  });

  it("nothing happens before the time is up", () => {
    const p = start(fresh(len, DAY), 0);
    expect(tick(p, len, 25 * MIN - 1, DAY).finished).toBeNull();
  });

  it("every 4th focus earns the long break, which then resets the round", () => {
    let p = fresh(len, DAY);
    for (let i = 0; i < 3; i++) {
      p = advance(p, len, true, DAY); // focus done
      expect(p.phase).toBe("short");
      p = advance(p, len, true, DAY); // break done
    }
    p = advance(p, len, true, DAY);
    expect(p.phase).toBe("long");
    expect(p.left).toBe(15 * MIN);
    p = advance(p, len, true, DAY);
    expect(p.phase).toBe("focus");
    expect(p.doneInRound).toBe(0);
    expect(p.sessions).toBe(4);
  });

  it("skipping a focus doesn't count it", () => {
    const p = advance(fresh(len, DAY), len, false, DAY);
    expect(p.phase).toBe("short");
    expect(p.sessions).toBe(0);
    expect(p.doneInRound).toBe(0);
  });

  it("counts the focus length the session actually had", () => {
    const p = advance(fresh({ ...len, focus: 45 }, DAY), len, true, DAY);
    expect(p.focusMin).toBe(45);
  });
});

describe("lengths and days", () => {
  it("new lengths apply to an untouched phase only", () => {
    const longer = { ...len, focus: 45 };
    expect(applyLengths(fresh(len, DAY), longer).left).toBe(45 * MIN);
    const paused = pause(start(fresh(len, DAY), 0), 5 * MIN);
    expect(applyLengths(paused, longer).left).toBe(20 * MIN);
  });

  it("today's counters reset on a new day", () => {
    const p = advance(fresh(len, DAY), len, true, DAY);
    expect(tick(p, len, 0, "2026-10-21").state.sessions).toBe(0);
  });

  it("parse falls back to a fresh timer on junk", () => {
    expect(parse("{nope", len, DAY).phase).toBe("focus");
    expect(parse(null, len, DAY).left).toBe(25 * MIN);
    const saved = JSON.stringify(advance(fresh(len, DAY), len, true, DAY));
    expect(parse(saved, len, DAY).sessions).toBe(1);
  });
});
