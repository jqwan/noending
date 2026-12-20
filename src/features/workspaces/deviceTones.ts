import { useEffect, useMemo } from "react";
import { readViewPreference, writeViewPreference } from "../../hooks/useViewState";

const key = "workspaces.tones.v1";
const count = 6;
type Tones = Record<string, number>;
function valid(value: unknown): value is Tones {
  return value !== null && typeof value === "object" && !Array.isArray(value) &&
    Object.values(value).every(n => Number.isInteger(n) && n >= 0 && n < count);
}

// Reserve surviving origins first, even when a new device comes first in the list.
// Forgetting a workspace also drops its address from the saved preference.
export function useDeviceTones(sources: readonly { origin: string }[]) {
  const tones = useMemo(() => {
    const saved = readViewPreference<Tones>(key, {}, valid);
    const next: Tones = {};
    const usage = Array<number>(count).fill(0);
    for (const { origin } of sources) {
      if (saved[origin] === undefined) continue;
      next[origin] = saved[origin];
      usage[next[origin]]++;
    }
    for (const { origin } of sources) {
      if (next[origin] !== undefined) continue;
      next[origin] = usage.indexOf(Math.min(...usage));
      usage[next[origin]]++;
    }
    return next;
  }, [sources]);
  useEffect(() => writeViewPreference(key, tones), [tones]);
  return tones;
}
