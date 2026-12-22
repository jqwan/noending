import { copyToClipboard } from "../../components/common";
import { DetailSection } from "../../components/DetailSection";
import Icon from "../../components/Icon";
import { showToast } from "../../components/Toast";

export default function AgentPublicCard({ id, name }: { id: string; name: string }) {
  return <DetailSection sectionId="agent-identity" className="agent-card" label="公开名片"
    title={<><Icon name="spark" /><span>公开名片</span></>}>
    <div className="agent-card-name">
      <strong>{name}</strong>
      <button type="button" className="btn ghost small agent-card-id" title={`智能体 ID · ${id}`}
        aria-label="复制智能体 ID" onClick={async () => showToast(await copyToClipboard(id) ? "已复制" : "复制失败")}>
        <bdi className="mono">{id.slice(0, 8)}</bdi><Icon name="copy" />
      </button>
    </div>
  </DetailSection>;
}
