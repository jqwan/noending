import { useId, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { DetailFields, DetailListRow } from "../../components/DetailSection";
import Icon, { type IconName } from "../../components/Icon";
import { Field } from "../../components/common";
import { taskDate } from "../../taskDate";
import { dispatchIssue } from "../../taskLabels";
import { feedbackLabel } from "../sessions/mailboxOrigin";
import type { Dispatch } from "./taskSpace";

export function TextPreview({ body, label = "回信" }: { body: string; label?: string }) {
  const id = useId();
  const ref = useRef<HTMLDivElement>(null);
  const [clamped, setClamped] = useState(false);
  const [expanded, setExpanded] = useState(false);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el || expanded) return;
    const measure = () => setClamped(el.scrollHeight > el.clientHeight + 1);
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, [body, expanded]);

  return <>
    <div id={id} ref={ref} className={expanded ? "flow-wrap" : "flow-wrap task-reply-preview"}>
      {body}
    </div>
    {(clamped || expanded) && <button type="button" className="link small" aria-controls={id} aria-expanded={expanded}
      onClick={() => setExpanded(!expanded)}>{expanded ? "收起" + label : "展开完整" + label}</button>}
  </>;
}

function Disclosure({ title, icon, children }: { title: string; icon: IconName; children: ReactNode }) {
  const id = useId();
  const [open, setOpen] = useState(false);
  return <div className="round-disclosure">
    <DetailListRow title={title} icon={<Icon name={icon} />} disclosure={{ expanded: open, controls: id }}
      onOpen={() => setOpen(value => !value)} />
    <div className="round-archive-body" id={id} hidden={!open}>{open && children}</div>
  </div>;
}

function RecordId({ label, value }: { label: string; value: string }) {
  return <Field label={label} copyValue={value}>
    <span className="round-id" title={value}>{value}</span>
  </Field>;
}

function stamp(value: string) {
  const date = taskDate(value);
  const seconds = new Date(value).getSeconds();
  return date.length === 16 && Number.isFinite(seconds) ? date + ":" + String(seconds).padStart(2, "0") : date;
}

export function Timestamp({ value, start }: { value: string; start?: string }) {
  const full = stamp(value);
  const sameDay = start && full.startsWith(taskDate(start).slice(0, 10) + " ");
  return <time dateTime={value} title={full}>{sameDay ? full.slice(11) : full}</time>;
}

function DeliveryRecord({ d }: { d: Dispatch }) {
  return <div className="round-record">
    <div className="task-round-times">
      <div>发起<Timestamp value={d.created_at} start={d.created_at} /></div>
      {d.confirmed_at && <div>确认投递<Timestamp value={d.confirmed_at} start={d.created_at} /></div>}
      {d.accepted_at && <div>接单<Timestamp value={d.accepted_at} start={d.created_at} /></div>}
    </div>
    {d.verified_stop && <div className="round-delivery flow-wrap">
      {d.verified_stop === "peer_confirmed" ? "远程设备已确认停止" : d.verified_stop}
    </div>}
    <DetailFields>
      <RecordId label="来源会话" value={d.sender_session_id} />
      {d.target_session_id && <RecordId label="目标会话" value={d.target_session_id} />}
      {d.message_id && <RecordId label="原信 ID" value={d.message_id} />}
      {d.replies?.map((r, i, all) => {
        const label = all.length === 1 ? "回信 ID" : `第 ${i + 1} 封回信 ID`;
        return <RecordId key={r.message_id} label={label} value={r.message_id} />;
      })}
      <RecordId label="调度 ID" value={d.id} />
    </DetailFields>
  </div>;
}

function deliveryNote(d: Dispatch) {
  if (d.approved != null) return;
  const issue = dispatchIssue(d);
  const reason = d.reason?.trim();
  if (reason) return reason !== issue ? reason : undefined;
  if (d.delivery !== "failed" && d.delivery !== "uncertain") return;
  const proof = d.proof?.trim();
  if (!proof || proof === issue) return;
  if (proof === "peer_waiting") return "正在等待远程设备确认投递。";
  if (proof === "peer_conflict") return "远程设备的投递记录不一致，请核实原会话。";
  return proof;
}

export function RoundDetails({ d }: { d: Dispatch }) {
  const note = deliveryNote(d);
  return <>
    {note && <div className="round-delivery flow-wrap">{note}</div>}
    {d.instruction && <div className="round-text">
      <div className="flow-meta"><b><Icon name="send" />派工原信</b></div>
      <TextPreview body={d.instruction} label="原信" />
    </div>}
    {d.replies?.map(r => <div key={r.message_id} className="round-text">
      <div className="flow-meta">
        <b><Icon name="inbox" />{r.late ? "迟到回复" : feedbackLabel(r.feedback) ?? "回信"}</b>
        <Timestamp value={r.created_at} start={d.created_at} />
      </div>
      {r.body && <TextPreview body={r.body} />}
    </div>)}
    <div className="detail-list-compact round-archive">
      <Disclosure title="投递记录" icon="clock"><DeliveryRecord d={d} /></Disclosure>
    </div>
  </>;
}
