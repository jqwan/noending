import { expect, it } from "vitest";
import { taskDate } from "./taskDate";

it("keeps calendar days and renders scheduled instants in local time, including midnight", () => {
  expect(taskDate("2026-12-21")).toBe("2026-12-21");
  const midnight = new Date(2026, 11, 21, 0, 30);
  expect(taskDate(midnight.toISOString())).toBe("2026-12-21 00:30");
  expect(taskDate("2026-12-21T00:30:00+08:00")).toBe(taskDate("2026-12-20T16:30:00Z"));
});
