import { useState } from "react";
import { api } from "../../api";
import { ActionDialog } from "../../components/ActionDialog";
import { copyToClipboard, Field } from "../../components/common";
import { DetailContent, DetailFields, DetailSection } from "../../components/DetailSection";
import DialogActions from "../../components/DialogActions";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import { showToast } from "../../components/Toast";
import type { ProjectAgent } from "../../types";
import SpecialtyField, { validSpecialty } from "./SpecialtyField";

type Props = {
  agent: ProjectAgent & { id: string };
  projectId: string;
  name: string;
  archived: boolean;
  onSaved: (agent: ProjectAgent, file: "card") => void;
  onRefresh: () => void;
};

function CopyId({ id, label }: { id: string; label: string }) {
  return <button type="button" className="btn ghost small agent-card-id" title={`${label} · ${id}`}
    aria-label={`复制${label}`} onClick={async () => showToast(await copyToClipboard(id) ? "已复制" : "复制失败")}>
    <bdi className="mono">{id.slice(0, 8)}</bdi><Icon name="copy" />
  </button>;
}

export default function AgentPublicCard({ agent, projectId, name, archived, onSaved, onRefresh }: Props) {
  const [source, setSource] = useState(false);
  const [edit, setEdit] = useState<ProjectAgent | null>(null);
  const { revision, state } = agent.card;
  const editable = !archived && state !== "unavailable";
  const toggle = source ? "查看名片" : "查看 IDENTITY.md";
  async function save(expected: string | null, specialty: string) {
    try {
      onSaved(await api.updateAgentProfile(projectId, expected, { file: "card", specialty }), "card");
      setSource(false);
    } catch (err) {
      onRefresh();
      throw err;
    }
  }

  return <DetailSection sectionId="agent-identity" className="agent-card" label="公开名片"
    title={<><Icon name="spark" /><span>公开名片</span></>}
    actions={({ expand }) => <>
      {agent.identity && <button type="button" className="btn ghost icon-button small" title={toggle} aria-label={toggle}
        onClick={() => { expand(); setSource(!source); }}><Icon name={source ? "spark" : "file"} /></button>}
      {editable && <>
        <button type="button" className="btn ghost icon-button small" title="编辑名片" aria-label="编辑名片"
          onClick={() => { expand(); setEdit(agent); }}><Icon name="edit" /></button>
      </>}
    </>}>
    {state === "unavailable" ? <Notice tone="error">无法读取 IDENTITY.md，请检查文件格式。</Notice>
      : source ? <DetailContent label="IDENTITY.md"><pre className="agent-card-source mono">{agent.identity}</pre></DetailContent>
      : <>
        <div className="agent-card-name"><strong>{name}</strong><CopyId id={agent.id} label="智能体 ID" /></div>
        {!!agent.positions?.length && <div className="row detail-field-badges">{agent.positions.map((title, i) =>
          <span className="badge accent" key={i}>{title}</span>)}</div>}
        {agent.specialty && <DetailFields><Field label="职业专长">{agent.specialty}</Field></DetailFields>}
      </>}
    {edit && editable && <CardEditor profile={edit} changed={edit.card.revision !== revision}
      onClose={() => setEdit(null)} save={specialty => save(edit.card.revision, specialty)} />}
  </DetailSection>;
}

function CardEditor({ profile, changed, onClose, save }: {
  profile: ProjectAgent; changed: boolean; onClose: () => void;
  save: (specialty: string) => Promise<void>;
}) {
  const [specialty, setSpecialty] = useState(profile.specialty ?? "");
  const valid = validSpecialty(specialty);
  return <ActionDialog title="编辑名片" onClose={onClose}>
    {({ busy, onCancel, run }) => <form className="ui-form" onSubmit={event => {
      event.preventDefault();
      if (busy || !valid || changed) return;
      run(() => save(specialty.trim()));
    }}>
      <SpecialtyField value={specialty} onChange={setSpecialty} disabled={busy} />
      {changed && <Notice tone="warning">名片已更新。请保留需要的草稿并重新打开编辑。</Notice>}
      <DialogActions>
        <button type="button" className="btn" disabled={busy} onClick={onCancel}>取消</button>
        <button type="submit" className="btn primary" disabled={busy || !valid || changed}>保存修改</button>
      </DialogActions>
    </form>}
  </ActionDialog>;
}
