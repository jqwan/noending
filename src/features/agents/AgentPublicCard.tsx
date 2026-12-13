import { useState } from "react";
import { api } from "../../api";
import { ActionDialog } from "../../components/ActionDialog";
import { copyToClipboard, Field } from "../../components/common";
import CustomSelect from "../../components/CustomSelect";
import { DetailContent, DetailFields, DetailList, DetailListRow, DetailSection } from "../../components/DetailSection";
import DialogActions from "../../components/DialogActions";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import { showToast } from "../../components/Toast";
import type { AgentContact, AgentPatch, ProjectAgent, SessionListItem } from "../../types";
import { MailboxComposer } from "../sessions/MailboxMessages";
import { agentDisplayLabel, sessionDisplayTitle } from "../sessions/sessionDisplay";
import { introLimit } from "./agentTemplates";
import { AgentMarkdown, RestoreAgentDocument } from "./ProjectAgentSection";
import SpecialtyField, { validSpecialty } from "./SpecialtyField";

type Props = {
  agent: ProjectAgent & { id: string; workspace_path_id: string };
  projectId: string;
  name: string;
  archived: boolean;
  sessions: SessionListItem[];
  onSaved: (agent: ProjectAgent, file: "intro") => void;
  onRefresh: () => void;
};

function CopyId({ id, label }: { id: string; label: string }) {
  return <button type="button" className="btn ghost small agent-card-id" title={`${label} · ${id}`}
    aria-label={`复制${label}`} onClick={async () => showToast(await copyToClipboard(id) ? "已复制" : "复制失败")}>
    <bdi className="mono">{id.slice(0, 8)}</bdi><Icon name="copy" />
  </button>;
}

export default function AgentPublicCard({ agent, projectId, name, archived, sessions, onSaved, onRefresh }: Props) {
  const [source, setSource] = useState(false);
  const [edit, setEdit] = useState<ProjectAgent | null>(null);
  const [restore, setRestore] = useState<{ revision: string | null } | null>(null);
  const [target, setTarget] = useState<AgentContact | null>(null);
  const available = sessions.filter(s => !s.archived_at && s.workspace_path_id === agent.workspace_path_id);
  const contacts = (agent.contacts ?? []).filter(c => available.some(s => s.id === c.session_id));
  const { content, revision, state } = agent.intro;
  const text = Array.from(content.trim());
  const excerpt = text.length > introLimit ? text.slice(0, introLimit - 1).join("") + "…" : content;
  const editable = !archived && state !== "unavailable";
  const toggle = source ? "查看名片" : "查看 IDENTITY.md";
  async function save(expected: string | null, patch: AgentPatch) {
    try {
      onSaved(await api.updateAgentProfile(projectId, expected, patch), "intro");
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
        <button type="button" className="btn ghost icon-button small" title="从模板恢复简介" aria-label="从模板恢复简介"
          onClick={() => setRestore({ revision })}><Icon name="adopt" /></button>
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
        {excerpt.trim() ? <AgentMarkdown label="名片简介" content={excerpt} /> : <p className="detail-empty">尚未填写简介</p>}
        {!archived && <div className="agent-card-contacts">
          <div className="small muted">联系会话</div>
          {contacts.length ? <DetailList compact label="公开联系会话">{contacts.map(c =>
            <DetailListRow key={c.session_id} title={<span className="agent-card-label"><bdi>{c.label}</bdi>
              {c.is_default && <span className="badge">默认</span>}</span>}
              description={<><span className="agent-card-duty">{c.responsibility}</span>
                <CopyId id={c.session_id} label={`${c.label}会话 ID`} /></>}
              actions={<button type="button" className="btn small ghost icon-button" title={`给${c.label}写信`}
                aria-label={`给${c.label}写信`} onClick={() => setTarget(c)}><Icon name="chatPlus" /></button>} />
          )}</DetailList> : <p className="detail-empty">暂无公开会话</p>}
        </div>}
      </>}
    {edit && editable && <CardEditor profile={edit} sessions={available} changed={edit.intro.revision !== revision}
      onClose={() => setEdit(null)} save={patch => save(edit.intro.revision, patch)} />}
    {restore && editable && <RestoreAgentDocument file="intro" title="从模板恢复简介" filename="名片简介"
      onClose={() => setRestore(null)} onRestore={content => save(restore.revision, { file: "intro", content })} />}
    {target && <MailboxComposer sessionId={target.session_id} localRecipient={`${name} · ${target.label}`}
      localUnavailable={archived || !contacts.some(c => c.session_id === target.session_id && c.label === target.label)}
      onClose={() => setTarget(null)} onSent={() => { setTarget(null); showToast("已发信"); }} />}
  </DetailSection>;
}

function CardEditor({ profile, sessions, changed, onClose, save }: {
  profile: ProjectAgent; sessions: SessionListItem[]; changed: boolean; onClose: () => void;
  save: (patch: AgentPatch) => Promise<void>;
}) {
  const [intro, setIntro] = useState(profile.intro.content);
  const [specialty, setSpecialty] = useState(profile.specialty ?? "");
  const [contacts, setContacts] = useState<AgentContact[]>(profile.contacts ?? []);
  const remaining = sessions.filter(s => !contacts.some(c => c.session_id === s.id));
  const length = Array.from(intro.trim()).length;
  const valid = validSpecialty(specialty) && length <= introLimit && contacts.every(c => c.label.trim() && !c.label.trim().endsWith("（默认）")
    && c.responsibility.trim() && sessions.some(s => s.id === c.session_id));
  const sessionLabel = (s: SessionListItem) => `${sessionDisplayTitle(s.title)} · ${agentDisplayLabel(s.agent)} · ${s.id.slice(0, 8)}`;
  function update(id: string, fields: Partial<AgentContact>) {
    setContacts(rows => rows.map(c => c.session_id === id ? { ...c, ...fields } : c));
  }
  function remove(id: string) {
    const next = contacts.filter(c => c.session_id !== id);
    if (next.length && !next.some(c => c.is_default)) next[0] = { ...next[0], is_default: true };
    setContacts(next);
  }
  return <ActionDialog title="编辑名片" onClose={onClose}>
    {({ busy, onCancel, run }) => <form className="ui-form" onSubmit={event => {
      event.preventDefault();
      if (busy || !valid || changed) return;
      run(() => save({ file: "card", content: intro, contacts,
        ...(specialty.trim() !== (profile.specialty ?? "") && { specialty: specialty.trim() }) }));
    }}>
      <SpecialtyField value={specialty} onChange={setSpecialty} disabled={busy} />
      <label className="dialog-field">
        <span className="agent-card-form-row"><span className="label bold">简介</span>
          <span className="muted small">{length} / {introLimit} 字</span></span>
        <textarea className="input textarea" aria-label="名片简介" rows={4} disabled={busy}
          value={intro} aria-invalid={length > introLimit} onChange={e => setIntro(e.target.value)} />
      </label>
      <div className="dialog-field">
        <span className="label bold">联系会话</span>
        <span className="muted small">只公开名称、分工和会话 ID。名片中不显示原会话标题。</span>
        {contacts.map((c,i) => {
          const session = sessions.find(s => s.id === c.session_id);
          return <div className="agent-card-editor-row" key={c.session_id}>
            <div className="agent-card-form-row">
              <span className="small muted agent-card-native" title={c.session_id}>{session ? sessionLabel(session) : "会话已失效，请移除"}</span>
              <button type="button" className="btn small ghost" disabled={busy} aria-pressed={c.is_default}
                onClick={() => setContacts(contacts.map(row => ({ ...row, is_default: row === c })))}
                aria-label={`将第${i+1}条会话设为默认`}>{c.is_default ? "默认" : "设为默认"}</button>
              <button type="button" className="btn small ghost icon-button" disabled={busy} title="取消公开"
                aria-label={`取消公开第${i+1}条会话`} onClick={() => remove(c.session_id)}><Icon name="close" /></button>
            </div>
            <input type="text" className="input" value={c.label} aria-label={`公开名称 ${i+1}`} placeholder="公开名称，如日常协调" disabled={busy}
              maxLength={32} onChange={e => update(c.session_id,{label:e.target.value})} />
            <input type="text" className="input" value={c.responsibility} aria-label={`会话分工 ${i+1}`} placeholder="遇到什么事可以找这条会话" disabled={busy}
              maxLength={120} onChange={e => update(c.session_id,{responsibility:e.target.value})} />
          </div>;
        })}
        {remaining.length ? <CustomSelect ariaLabel="添加联系会话" placeholder="添加联系会话" value="" disabled={busy}
          onChange={id => setContacts([...contacts, { session_id:id, label:"", responsibility:"", is_default:!contacts.length }])}
          options={remaining.map(s => ({ value:s.id, label:sessionLabel(s) }))} />
          : !contacts.length && <div className="detail-empty">档案下暂无可选会话</div>}
      </div>
      {changed && <Notice tone="warning">名片已更新。请保留需要的草稿并重新打开编辑。</Notice>}
      <DialogActions>
        <button type="button" className="btn" disabled={busy} onClick={onCancel}>取消</button>
        <button type="submit" className="btn primary" disabled={busy || !valid || changed}>保存修改</button>
      </DialogActions>
    </form>}
  </ActionDialog>;
}
