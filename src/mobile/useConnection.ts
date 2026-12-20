import { useCallback, useEffect, useRef, useState } from "react";
import { MobileError, type MobileApi, type Status } from "./contracts";

function describe(error: unknown): string {
  if (error instanceof MobileError) {
    if (error.status === 502 || error.status === 503)
      return "已连接到电脑的私网入口，NoEnding 暂时没有响应。";
    if (error.code === "remote_unavailable") return "电脑正在确认远程联机状态。";
    if (error.code === "timeout" || error.status === 504) return "等待电脑响应超时。";
  }
  return error instanceof Error ? error.message : "无法连接电脑。";
}

// Only status checks are replaceable. A write that lost its response must
// still be resolved by the original receipt in useIntent.
export function useConnection(api: MobileApi, verified: (status: Status) => void, directory?: { grant?: string }) {
  const [connection, setConnection] = useState<"checking" | "online" | "offline">("checking");
  const [error, setError] = useState("");
  const [epoch, setEpoch] = useState(0);
  const refresh = useRef<() => void>();
  const reconnect = useCallback(() => refresh.current?.(), []);

  useEffect(() => {
    let retry = 1000;
    let timer: number | undefined;
    let pending: AbortController | undefined;
    let suspended = document.hidden;

    function cancel() {
      window.clearTimeout(timer);
      pending?.abort();
      pending = undefined;
    }
    async function check() {
      if (suspended || document.hidden || pending) return;
      const attempt = new AbortController();
      pending = attempt;
      const before = directory?.grant;
      try {
        const next = await api.status(attempt.signal);
        // Desktop IPC can complete even after cancellation.
        if (attempt.signal.aborted) return;
        // A newer directory result may already have replaced or cleared this grant.
        if (directory && before !== directory.grant && directory.grant !== next.device_id) {
          timer = window.setTimeout(check, 0);
          return;
        }
        verified(next);
        setConnection("online");
        setError("");
        setEpoch(n => n + 1);
        retry = 1000;
        timer = window.setTimeout(check, 3000);
      } catch (failure) {
        if (attempt.signal.aborted) return;
        if (directory && failure instanceof MobileError && [401, 403].includes(failure.status)
          && before === directory.grant) {
          verified({ authorized: false, pairing_state: "denied", device_name: null });
        }
        setConnection("offline");
        setError(describe(failure));
        timer = window.setTimeout(check, retry);
        retry = Math.min(10000, retry * 2);
      } finally {
        if (pending === attempt) pending = undefined;
      }
    }
    function resume() {
      if (document.hidden) return;
      suspended = false;
      cancel();
      retry = 1000;
      setConnection("checking");
      setError("");
      void check();
    }
    function suspend() {
      suspended = true;
      cancel();
      setConnection("checking");
    }
    function offline() {
      cancel();
      setConnection("offline");
      setError("网络已断开。");
      // Some WebViews miss the next online event.
      if (!suspended) timer = window.setTimeout(check, 3000);
    }
    const visibility = () => document.hidden ? suspend() : resume();
    const network = (navigator as Navigator & { connection?: EventTarget & { type?: string } }).connection;
    let transport = network?.type;
    const changed = () => {
      // RTT and throughput estimates also emit change. Avoid flicker on a healthy link.
      if (transport !== network?.type) {
        transport = network?.type;
        resume();
      }
    };
    refresh.current = resume;
    void check();
    document.addEventListener("visibilitychange", visibility);
    window.addEventListener("pagehide", suspend);
    window.addEventListener("pageshow", resume);
    window.addEventListener("online", resume);
    window.addEventListener("offline", offline);
    network?.addEventListener("change", changed);
    return () => {
      suspended = true;
      cancel();
      refresh.current = undefined;
      document.removeEventListener("visibilitychange", visibility);
      window.removeEventListener("pagehide", suspend);
      window.removeEventListener("pageshow", resume);
      window.removeEventListener("online", resume);
      window.removeEventListener("offline", offline);
      network?.removeEventListener("change", changed);
    };
  }, [api, verified, directory]);

  return { connection, error, epoch, reconnect };
}
