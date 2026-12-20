import { useRef } from "react";

// A retry of the same unresolved write uses its original key. A successful write ends the intent.
export function useWriteIntent() {
  const pending = useRef<{key:string; id:string}>();
  return async <T,>(args: unknown, send: (id:string) => Promise<T>) => {
    const key = JSON.stringify(args);
    if (pending.current?.key !== key) pending.current = {key, id:crypto.randomUUID()};
    const intent = pending.current;
    const result = await send(intent.id);
    if (pending.current === intent) pending.current = undefined;
    return result;
  };
}
