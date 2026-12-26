import { useCallback, useEffect, useRef, useState } from "react";
import type { TerminalMessageDelivery } from "../types";
import { MobileError, type IntentRecord, type MobileApi } from "./contracts";

const intentKey = (scope?: string) => "noending.mobile.pending.v1" + (scope ? "." + scope : "");
function load(key: string): IntentRecord | null {
  try {
    const x = JSON.parse(localStorage.getItem(key) ?? "null");
    if (!x || typeof x.request_id !== "string" || typeof x.target !== "string" || x.kind !== "session") return null;
    if (x.action === "message") {
      // Older pending messages only had immediate delivery. No body is persisted,
      // so a restored request only queries its existing receipt.
      if (x.delivery === undefined) return { ...x, delivery: "steer" };
      return x.delivery === "queue" || x.delivery === "steer" ? x : null;
    }
    return x.action === "resume" || x.action === "send" ? x : null;
  } catch { return null; }
}
function store(key: string, record: IntentRecord | null) {
  try { if (record) localStorage.setItem(key, JSON.stringify(record)); else localStorage.removeItem(key); } catch { /* storage may be disabled */ }
}
export function clearIntent(scope?: string) { store(intentKey(scope), null); }
const successNotice = (action: IntentRecord["action"]) => action === "send" ? "信件已送达会话信箱。" : action === "message" ? "已提交到终端；请查看会话运行情况。" : "原会话接续请求已确认。";
type Phase = "checking" | "unknown" | "running" | "missing" | "interrupted" | "sending";
export function useIntent(api: MobileApi, epoch: number, online: boolean, onError: (e: unknown) => void, onSuccess: () => void) {
  const key = intentKey(api.workspaceKey);
  const [record, setRecord] = useState<IntentRecord | null>(() => load(key));
  const latest = useRef(record);
  const [phase, setPhase] = useState<Phase>("checking");
  const [notice, setNotice] = useState("");
  const [retryable, setRetryable] = useState(false);
  const [completed, setCompleted] = useState<IntentRecord | null>(null);
  const body = useRef<string>();
  const busy = useRef(false); const alive = useRef(false);
  const authorized = useRef(online); authorized.current = online;
  const report = useRef(onError); report.current = onError;
  const success = useRef(onSuccess); success.current = onSuccess;
  useEffect(() => { alive.current = true; return () => { alive.current = false; }; }, []);
  const clear = useCallback(() => {
    latest.current = null; body.current = undefined; setRetryable(false); store(key, null); setRecord(null);
  }, [key]);
  const check = useCallback(async () => {
    const current = latest.current;
    if (!current || busy.current || !authorized.current) return;
    busy.current = true; setPhase("checking");
    try {
      const receipt = await api.receipt(current.request_id);
      if (!alive.current) return;
      if (receipt.status === "completed" && receipt.response?.ok) {
        setCompleted(current); clear(); setNotice(successNotice(current.action)); success.current();
      } else if (receipt.status === "completed" && receipt.response) {
        clear(); setNotice(receipt.response.error?.message ?? "提交未成功，请核对后重新操作。");
      } else {
        setPhase(receipt.status === "interrupted" ? "interrupted" : "running");
        setNotice(receipt.status === "interrupted" ? "桌面请求中断，请先核对信箱或会话状态，不自动重投。" : "桌面正在处理，请等待确认。");
      }
    } catch (e) {
      if (!alive.current) return;
      if (e instanceof MobileError && e.status === 404) {
        setPhase("missing");
        setRetryable(current.action === "resume" || body.current !== undefined);
        setNotice("尚未找到该请求的回执，请核对后决定是否重试原请求。");
      } else {
        setPhase("unknown"); setNotice("结果暂未确认；连接恢复后将查询原请求，不会自动重复发送。"); report.current(e);
      }
    } finally { busy.current = false; }
  }, [api, clear]);
  useEffect(() => { if (online) void check(); }, [epoch, online, check]);
  async function post(current: IntentRecord) {
    if (busy.current || !authorized.current || !alive.current) return;
    busy.current = true; setPhase("sending"); setNotice("正在提交…");
    try {
      if (current.action === "message") await api.sendMessage(current, body.current!);
      else if (current.action === "send") await api.send(current, body.current!);
      else await api.resume(current);
      if (!alive.current) return;
      setCompleted(current); clear();
      setNotice(successNotice(current.action));
      success.current();
    } catch (e) {
      if (alive.current) {
        setPhase("unknown");
        setNotice(e instanceof MobileError && e.status > 0 ? `${e.message} 请先查询回执，不要重复提交。` : "结果暂未确认；请查询回执，不要重复提交。");
        report.current(e);
      }
    } finally { busy.current = false; }
  }
  function start(target: string, action: IntentRecord["action"], text?: string, delivery: TerminalMessageDelivery = "queue", resumeIfNeeded = false) {
    if (latest.current || busy.current || !authorized.current) return false;
    if (!globalThis.crypto?.randomUUID) { setNotice("安全连接不可用，无法创建请求。请使用私有 HTTPS 地址。"); return false; }
    const base = { request_id: crypto.randomUUID(), kind: "session" as const, target };
    const current: IntentRecord = action === "message" ? { ...base, action, delivery } : { ...base, action };
    if (current.action === "message" && resumeIfNeeded) current.resume_if_needed = true;
    body.current = text; setRetryable(action === "resume" || text !== undefined);
    latest.current = current; store(key, current); setRecord(current);
    void post(current);
    return true;
  }
  return { record, phase, notice, start, check, retryable, completed,
    dismissNotice: () => { if (!latest.current) setNotice(""); },
    retry: () => { if (latest.current && phase === "missing" && retryable) void post(latest.current); },
    discard: () => { if (phase === "missing" || phase === "interrupted") { clear(); setNotice("已结束本次待确认操作。请先核对信箱或会话，再发起新的操作。"); } },
  };
}
