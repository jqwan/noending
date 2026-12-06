import { useEffect, useState } from "react";

export function useResourceRead<T>(resource: {
  useValue: (key: string) => T | undefined;
  revalidate: (key: string) => Promise<T>;
}, key: string) {
  const value = resource.useValue(key);
  const [error, setError] = useState("");
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    let active = true;
    setError("");
    resource.revalidate(key).catch(failure => { if (active) setError(String(failure)); });
    return () => { active = false; };
  }, [resource, key, attempt]);
  return { value, error, retry: () => setAttempt(count => count + 1) };
}
