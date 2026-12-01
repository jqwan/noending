import { useEffect, useState } from "react";
import { api } from "../../api";
import { EVT_SYNCED } from "../../app/routes";
import type { SummaryDelegation, SummaryTargetKind } from "../../types";
import { sessionDisplayTitle } from "./sessionDisplay";

const labels = {
  delivered: "已投递，待查收", read: "已读，待提交", submitting: "正在提交",
  saved: "摘要已保存", skipped: "没有可提取的内容", no_change: "摘要已是最新",
  failed: "提交失败", interrupted: "提交中断，结果待核实",
} satisfies Record<SummaryDelegation["state"], string>;

export default function SummaryDelegationStatus({ kind, id, onSaved }: {
  kind: SummaryTargetKind; id: string; onSaved: () => void;
}) {
  const [receipt, setReceipt] = useState<SummaryDelegation | null>(null);
  const [error, setError] = useState("");
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    let active = true;
    let request = 0;
    let previous: SummaryDelegation | null = null;
    let timer: number | undefined;
    const refresh = async () => {
      window.clearTimeout(timer);
      const seq = ++request;
      try {
        const next = await api.latestSummaryDelegation(kind, id);
        if (!active || seq !== request) return;
        if (previous && next?.state === "saved" &&
            (previous.message_id !== next.message_id || previous.state !== "saved")) onSaved();
        previous = next;
        setReceipt(next);
        setError("");
        // Reading mail or writing a CLI receipt need not change the summary itself.
        if (next && ["delivered", "read", "submitting"].includes(next.state)) {
          timer = window.setTimeout(refresh, 4000);
        }
      } catch (e) {
        if (active && seq === request) setError(String(e));
      }
    };
    void refresh();
    window.addEventListener(EVT_SYNCED, refresh);
    return () => {
      active = false;
      window.clearTimeout(timer);
      window.removeEventListener(EVT_SYNCED, refresh);
    };
  }, [kind, id, attempt, onSaved]);
  return <>
    {receipt && <p className="small muted summary-delegation-status" role="status">
      最近委托 · <span title={receipt.recipient}>{sessionDisplayTitle(receipt.title)}</span> · {labels[receipt.state]}{receipt.error && `：${receipt.error}`}
    </p>}
    {error && <div className="small" role="alert">读取委托回执失败：{error}
      <button type="button" className="btn ghost small" onClick={() => setAttempt(n => n + 1)}>重试</button>
    </div>}
  </>;
}
