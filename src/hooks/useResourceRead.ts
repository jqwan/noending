import { useCallback, useEffect, useState } from "react";

export function useResourceRead<T>(resource: {
  useValue: (key: string) => T | undefined;
  revalidate: (key: string, afterChange?: boolean) => Promise<T>;
}, key: string, enabled = true) {
  const value = resource.useValue(key);
  const [error, setError] = useState("");
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    let active = true;
    setError("");
    if (!enabled) return;
    resource.revalidate(key, attempt > 0).catch(failure => { if (active) setError(String(failure)); });
    return () => { active = false; };
  }, [resource, key, attempt, enabled]);
  const retry = useCallback(() => setAttempt(count => count + 1), []);
  return { value, error, retry };
}
