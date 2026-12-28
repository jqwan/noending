import { useEffect, useRef, useState } from "react";

// Serialize reads per mounted view, collapse invalidations, ignore late responses.
export function useRead<T>(load: () => Promise<T>, epoch: number | string, onError: (e: unknown) => void) {
  const [data, setData] = useState<T>();
  const [error, setError] = useState("");
  const latest = useRef(load); latest.current = load;
  const report = useRef(onError); report.current = onError;
  const active = useRef(false);
  const dirty = useRef(false);
  const running = useRef(false);
  useEffect(() => {
    active.current = true;
    return () => { active.current = false; dirty.current = false; };
  }, []);
  useEffect(() => {
    dirty.current = true;
    if (running.current) return;
    running.current = true;
    void (async () => {
      while (active.current && dirty.current) {
        dirty.current = false;
        try {
          const next = await latest.current();
          if (active.current) { setData(next); setError(""); }
        } catch (e) {
          if (active.current) { setError(e instanceof Error ? e.message : "读取失败"); report.current(e); }
        }
      }
      running.current = false;
    })();
  }, [epoch]);
  return { data, error };
}
