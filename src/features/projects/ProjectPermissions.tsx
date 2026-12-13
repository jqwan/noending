import { useId, useState } from "react";
import { api } from "../../api";
import { DetailSection } from "../../components/DetailSection";
import Notice from "../../components/Notice";
import Icon from "../../components/Icon";
import type { ProjectFilePermissions } from "../../types";

const defaults: ProjectFilePermissions = { vault: false };

export function VaultPermissionField({ scope, initial, checked, busy, onChange }: {
  scope: "project" | "agent" | "position";
  initial: boolean;
  checked: boolean;
  busy: boolean;
  onChange: (checked: boolean) => void;
}) {
  const description = useId();
  return <>
    <label className="row between">
      NoEnding 档案权限
      <input type="checkbox" disabled={busy} checked={checked} aria-describedby={description}
        data-dialog-autofocus={scope === "position" || undefined} onChange={event => onChange(event.target.checked)} />
    </label>
    <p id={description} className="small muted">{scope === "position"
      ? "现任及后续任职者可在自己的档案项目中，用内嵌终端读写工作区数据库和所有智能体的档案。"
      : "允许本项目所有内嵌会话读写工作区数据库和所有智能体的档案。"}
      {scope === "agent" && "关闭后仍可读写自己的档案。"}</p>
    {scope !== "project" && <p className="small muted">档案项目或任一现职授权即可访问。关闭此项不影响其他授权。{scope === "position" && "CLI 和 MCP 接口权限不变。"}</p>}
    {checked && <Notice tone="warning">直接修改数据库可能损坏工作区。{scope !== "position" && "使用 CLI 或 MCP 无需开启此项。"}</Notice>}
    {initial !== checked && (checked
      ? <p className="small muted" role="status">新增权限在下次启动终端时生效。</p>
      : <Notice tone="warning" role="status">保存后会关闭权限被收回的终端。</Notice>)}
  </>;
}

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
  return <DetailSection sectionId="file-permissions" label="权限配置"
    actions={dirty && <span className="badge warn">未保存</span>}
    title={<><Icon name="shield" /><span>权限配置</span></>}>
    <VaultPermissionField scope={agent ? "agent" : "project"} busy={busy} initial={value.vault}
      checked={draft.vault} onChange={vault => { setDraft({ vault }); setError(""); }} />
    {error && <Notice>{error}</Notice>}
    {dirty && <div className="row">
      <button className="btn primary small" type="button" disabled={busy} onClick={() => void save()}>
        {busy ? "正在保存…" : "保存权限"}
      </button>
      <button className="btn ghost small" type="button" disabled={busy} onClick={() => { setDraft(value); setError(""); }}>取消</button>
    </div>}
  </DetailSection>;
}
