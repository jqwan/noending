import { useState } from "react";
import { copyToClipboard } from "../../components/common";
import { DetailContent, DetailSection } from "../../components/DetailSection";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import { showToast } from "../../components/Toast";
import type { ProjectAgent } from "../../types";

type Props = {
  agent: ProjectAgent & { id: string };
  name: string;
};

function CopyId({ id, label }: { id: string; label: string }) {
  return <button type="button" className="btn ghost small agent-card-id" title={`${label} · ${id}`}
    aria-label={`复制${label}`} onClick={async () => showToast(await copyToClipboard(id) ? "已复制" : "复制失败")}>
    <bdi className="mono">{id.slice(0, 8)}</bdi><Icon name="copy" />
  </button>;
}

export default function AgentPublicCard({ agent, name }: Props) {
  const [source, setSource] = useState(false);
  const { state } = agent.card;
  const toggle = source ? "查看名片" : "查看 IDENTITY.md";
  return <DetailSection sectionId="agent-identity" className="agent-card" label="公开名片"
    title={<><Icon name="spark" /><span>公开名片</span></>}
    actions={({ expand }) => <>
      {agent.identity && <button type="button" className="btn ghost icon-button small" title={toggle} aria-label={toggle}
        onClick={() => { expand(); setSource(!source); }}><Icon name={source ? "spark" : "file"} /></button>}
    </>}>
    {state === "unavailable" ? <Notice tone="error">无法读取 IDENTITY.md，请检查文件格式。</Notice>
      : source ? <DetailContent label="IDENTITY.md"><pre className="agent-card-source mono">{agent.identity}</pre></DetailContent>
      : <div className="agent-card-name"><strong>{name}</strong><CopyId id={agent.id} label="智能体 ID" /></div>}
  </DetailSection>;
}
