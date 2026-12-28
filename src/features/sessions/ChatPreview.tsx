import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import type { SessionMessage, TerminalSummary } from "../../types";
import AgentToolIcon from "../../components/AgentToolIcon";
import { MessageMarkdown } from "./MessageMarkdown";
import { agentDisplayLabel } from "./sessionDisplay";

type Frame = {
  terminal_id: string; session_id: string; identity_revision: number;
  activity_revision: number; sequence: number; text: string;
};

// Keep high-frequency snapshots outside the message list. A native preview is
// ephemeral: never bookmark, export or insert it into the stored transcript.
export default function ChatPreview({ terminal, sessionId, tail, show, onGrowth }: {
  terminal: TerminalSummary; sessionId: string; tail?: Pick<SessionMessage, "role" | "content">;
  show: boolean; onGrowth: () => void;
}) {
  const { terminal_id, identity_revision, activity } = terminal;
  const [frame, setFrame] = useState<Frame>();
  const latest = useRef({ activity: -1, sequence: -1 });
  useEffect(() => {
    let active = true;
    latest.current = { activity: -1, sequence: -1 };
    const release = listen<Frame>("terminal-chat-preview", ({ payload: next }) => {
      if (!active || next.session_id !== sessionId || next.terminal_id !== terminal_id ||
          next.identity_revision !== identity_revision || typeof next.text !== "string" ||
          !Number.isSafeInteger(next.activity_revision) || !Number.isSafeInteger(next.sequence)) return;
      const last = latest.current;
      if (next.activity_revision < last.activity ||
          (next.activity_revision === last.activity && next.sequence <= last.sequence)) return;
      latest.current = { activity: next.activity_revision, sequence: next.sequence };
      setFrame(next);
    }).catch(() => undefined);
    return () => { active = false; void release.then(off => off?.()); };
  }, [sessionId, terminal_id, identity_revision]);

  const current = show && frame && terminal.live && frame.session_id === sessionId && frame.terminal_id === terminal_id &&
    frame.identity_revision === identity_revision && activity?.state === "working" &&
    frame.activity_revision === activity.revision ? frame.text.trim() : "";
  const text = current && tail?.role === "assistant" && tail.content.trim() === current ? "" : current;
  useLayoutEffect(() => { if (text) onGrowth(); }, [text, onGrowth]);
  if (!text) return null;
  return <article className="event is-agent message-chat chat-preview" aria-label="正在生成的回复" aria-busy="true">
    <div className="head"><span className="who">
      <AgentToolIcon agent={terminal.agent} size={16} />{agentDisplayLabel(terminal.agent)}
    </span><span className="message-reveal-cursor" aria-hidden="true" /></div>
    <div className="body md-body message-prose"><MessageMarkdown text={text} /></div>
  </article>;
}
