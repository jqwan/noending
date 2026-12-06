import { useEffect, useState } from "react";

export function useResourceRead<T>(resource: {
  useValue: (key: string) => T | undefined;
  revalidate: (key: string) => Promise<T>;
}, key: string, enabled = true) {
  const value = resource.useValue(key);
  const [error, setError] = useState("");
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    let active = true;
    setError("");
    if (!enabled) return;
    resource.revalidate(key).catch(failure => { if (active) setError(String(failure)); });
    return () => { active = false; };
  }, [resource, key, attempt, enabled]);
  return { value, error, retry: () => setAttempt(count => count + 1) };
}
