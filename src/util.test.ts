import { describe, expect, it } from "vitest";
import { time12 } from "./util";

describe("time12", () => {
  it.each([
    ["00:00", "12:00 AM"],
    ["05:07", "5:07 AM"],
    ["11:59", "11:59 AM"],
    ["12:00", "12:00 PM"],
    ["16:05", "4:05 PM"],
    ["23:59", "11:59 PM"],
  ])("shows %s as %s", (from, to) => expect(time12(from)).toBe(to));

  it("takes a Date", () => expect(time12(new Date(2026, 11, 31, 18, 3))).toBe("6:03 PM"));
});
