import { useCallback, useSyncExternalStore } from "react";

const resources = new Set<(key?: string) => void>();

/** 只缓存读取快照；重新读取期间保留已有内容，错误由调用方展示。 */
export function createReadResource<T>(read: (key: string) => Promise<T>) {
  const values = new Map<string, T>();
  const listeners = new Map<string, Set<() => void>>();
  const pending = new Map<string, Promise<T>>();
  const changed = new WeakSet<Promise<T>>();
  const notify = (key: string) => listeners.get(key)?.forEach(listener => listener());
  const get = (key: string) => values.get(key);
  const set = (key: string, value: T) => {
    pending.delete(key);
    values.set(key, value);
    notify(key);
  };
  const clear = (key?: string) => {
    if (key !== undefined) {
      pending.delete(key); values.delete(key); notify(key);
    } else {
      pending.clear(); values.clear(); listeners.forEach((_, id) => notify(id));
    }
  };
  resources.add(clear);
  const refresh = (key: string): Promise<T> => {
    // Skip the first superseded snapshot. If events keep arriving faster
    // than reads, show successive snapshots while still draining the changes.
    const load = async (): Promise<T> => {
      let followUp = false;
      let failed = false;
      for (;;) {
        changed.delete(request);
        let value: T;
        try { value = await read(key); }
        catch (error) {
          if (failed || pending.get(key) !== request || !changed.has(request)) throw error;
          failed = true;
          continue;
        }
        if (pending.get(key) !== request) return value;
        failed = false;
        if (followUp || !changed.has(request)) {
          values.set(key, value);
          notify(key);
        }
        if (!changed.has(request) || pending.get(key) !== request) return value;
        followUp = true;
      }
    };
    const request: Promise<T> = Promise.resolve().then(load).finally(() => {
      if (pending.get(key) === request) pending.delete(key);
    });
    pending.set(key, request);
    return request;
  };
  const ensure = (key: string): Promise<void> | undefined => {
    if (values.has(key)) return;
    return (pending.get(key) ?? refresh(key)).then(() => {});
  };
  const revalidate = (key: string, afterChange = false): Promise<T> => {
    const current = pending.get(key);
    if (!current) return refresh(key);
    if (afterChange) changed.add(current);
    return current;
  };
  function useValue(key: string) {
    return useSyncExternalStore(useCallback(listener => {
      const subscribers = listeners.get(key) ?? new Set();
      subscribers.add(listener); listeners.set(key, subscribers);
      return () => { subscribers.delete(listener); if (!subscribers.size) listeners.delete(key); };
    }, [key, listeners]), useCallback(() => get(key), [key, get]));
  }
  return { get, set, clear, refresh, revalidate, ensure, useValue };
}

/** 删除对象或清理工作区缓存时，同时使迟到的读取失效。 */
export function clearReadResources(keys?: string[]) {
  for (const clear of resources) {
    if (keys) keys.forEach(key => clear(key));
    else clear();
  }
}
