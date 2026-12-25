import { useEffect, useRef } from "react";
import { api } from "../../api";
import { affectsSidebar, EVT_SYNCED, EVT_TERMINALS, onEvent } from "../../app/routes";
import type { TerminalResumeState } from "../../types";
import { createReadResource } from "../../hooks/readResource";

const resumeStates = createReadResource<Record<string, TerminalResumeState>>(async key => {
  const ids: string[] = JSON.parse(key);
  if (!ids.length) return {};
  try { return await api.getSessionTerminalStates(ids); }
  catch { return Object.fromEntries(ids.map(id => [id, { available: false, reason: "无法检查终端可用性，请稍后重试" }])); }
});

function stateKey(ids: string[]) {
  return JSON.stringify([...new Set(ids)].sort());
}

/** 与首屏数据并行启动，终端检测不阻塞页面切换。 */
export function warmTerminalResumeStates(ids: string[]) {
  if (ids.length) void resumeStates.ensure(stateKey(ids));
}

/** Batch fresh prerequisites separately from history loading; never block the page. */
export function useTerminalResumeStates(sessionIds: string[]) {
  const key = stateKey(sessionIds);
  const states = resumeStates.useValue(key);
  // 终端绑定会改变整批 ID。新批次未返回时，只沿用重叠会话的上次结果。
  const lastResolved = useRef<Record<string, TerminalResumeState>>({});
  useEffect(() => {
    if (states) lastResolved.current = states;
  }, [states]);
  useEffect(() => {
    const refresh = () => {
      void resumeStates.refresh(key);
    };
    void resumeStates.revalidate(key);
    const synced = (event: Event) => { if (affectsSidebar(event, "sessions")) refresh(); };
    window.addEventListener(EVT_SYNCED, synced);
    const offTerminals = onEvent(EVT_TERMINALS, refresh);
    window.addEventListener("focus", refresh);
    return () => { window.removeEventListener(EVT_SYNCED, synced); offTerminals(); window.removeEventListener("focus", refresh); };
  }, [key]);
  if (states) return states;
  const previous = lastResolved.current;
  return Object.fromEntries(sessionIds.filter(id => previous[id]).map(id => [id, previous[id]]));
}
