import { expect, it } from "vitest";
import { deskLayout, tracks } from "./deskLayout";

it.each([
  [5, 690, 900, 1, 1, 1],
  [3, 960, 550, 2, 1, 2],
  [3, 960, 710, 2, 2, 3],
  [3, 1480, 710, 3, 1, 3],
  [4, 1040, 710, 2, 2, 4],
  [5, 1040, 630, 2, 1, 2],
  [4, 2200, 750, 4, 1, 4],
])("fits %i sessions at %i × %i", (n, w, h, columns, rows, capacity) => {
  expect(deskLayout(n, w, h)).toEqual({ columns, rows, capacity });
});
it("clamps custom proportions to leave space for each neighbor", () => {
  expect(tracks(1240, 3, 388, [.15, .92])).toEqual([388,448,388]);
});
