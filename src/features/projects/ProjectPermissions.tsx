import { useState } from "react";
import { api } from "../../api";
import { DetailSection } from "../../components/DetailSection";
import Icon from "../../components/Icon";
import type { ProjectFilePermissions } from "../../types";

const defaults: ProjectFilePermissions = { vault: false };

export default function ProjectPermissions({ projectId, agent, value = defaults, onSaved, onRefresh }: {
  projectId: string;
  agent: boolean;
  value?: ProjectFilePermissions;
  onSaved: (permissions: ProjectFilePermissions) => void;
  onRefresh: () => void;
}) {
  const [draft, setDraft] = useState(value);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const dirty = draft.vault !== value.vault;
  const revoking = value.vault && !draft.vault;
  const save = async () => {
    if (busy || !dirty) return;
    setBusy(true);
    setError("");
    try {
      await api.setProjectFilePermissions(projectId, value, draft);
      onSaved(draft);
    } catch (e) {
      setError(String(e));
      onRefresh();
    } finally {
      setBusy(false);
    }
  };
  return <DetailSection sectionId="file-permissions" label="终端文件权限"
    title={<><Icon name="shield" /><span>终端文件权限</span></>}>
    <label className="row small">
      <input type="checkbox" disabled={busy} checked={draft.vault}
        onChange={e => setDraft({ vault: e.target.checked })} />
      NoEnding 档案权限
    </label>
    <p className="small muted">允许本项目所有内嵌会话读写工作区数据库和所有智能体的档案。{agent && "关闭后仍可读写自己的档案。"}</p>
    {draft.vault && <p className="small">直接修改数据库可能损坏工作区。使用 CLI 或 MCP 无需开启此项。</p>}
    {dirty && <p className="small muted">{revoking ? "保存后会关闭权限被收回的终端。" : "新增权限在下次启动终端时生效。"}</p>}
    {error && <p className="small error" role="alert">{error}</p>}
    {dirty && <div className="row">
      <button className="btn primary small" type="button" disabled={busy} onClick={() => void save()}>
        {busy ? "正在保存…" : "保存权限"}
      </button>
      <button className="btn ghost small" type="button" disabled={busy} onClick={() => { setDraft(value); setError(""); }}>取消</button>
    </div>}
  </DetailSection>;
}
