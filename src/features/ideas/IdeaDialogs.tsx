import { useId, useState } from "react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { api } from "../../api";
import { Modal } from "../../components/common";
import CustomSelect from "../../components/CustomSelect";
import DialogActions from "../../components/DialogActions";
import Notice from "../../components/Notice";
import { useResourceRead } from "../../hooks/useResourceRead";
import type { Idea, IdeaInput } from "../../types";
import { MD_COMPONENTS } from "../sessions/SessionMessage";
import { ideaProjects, ideasResource } from "./resources";
import "./ideas.css";

const UNASSIGNED = "__unassigned__";
const conflictMessage = "想法已被其他会话修改或删除。请关闭弹窗，查看最新内容后重新编辑。";
const isConflict = (error: unknown) => /冲突|版本|revision|conflict|stale|已更新或删除|已被.*修改|已被.*删除/i.test(String(error));
const bodyBytes = (body: string) => new TextEncoder().encode(body).length;

export function IdeaMarkdown({ body }: { body: string }) {
  return <ReactMarkdown remarkPlugins={[remarkGfm]} components={{
    ...MD_COMPONENTS,
    img: ({ alt }) => <span>图片：{alt || "未命名"}</span>,
  }}>{body}</ReactMarkdown>;
}

export function IdeaEditor({ initial, latest, onClose, onSaved }: {
  initial?: Idea; latest?: Idea; onClose: () => void; onSaved: (idea: Idea) => void;
}) {
  const id = useId();
  const { value: projects = [], error: projectError } = useResourceRead(ideaProjects, "projects", !!initial);
  const [title, setTitle] = useState(initial?.title ?? "");
  const [body, setBody] = useState(initial?.body ?? "");
  const [projectId, setProjectId] = useState(initial?.project_id ?? UNASSIGNED);
  const [bodyMode, setBodyMode] = useState<"edit" | "preview">("edit");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [conflicted, setConflicted] = useState(false);
  const stale = !!initial && (!latest || latest.revision !== initial.revision);
  const titleTooLong = Array.from(title).length > 200;
  const bodyTooLong = bodyBytes(body) > 64 * 1024;
  const valid = !!title.trim() && !titleTooLong && !bodyTooLong;
  const options = [{ value: UNASSIGNED, label: "无项目" }, ...projects
    .filter(project => project.visibility === "normal" && !project.is_agent && project.id !== "noending-system")
    .map(project => ({ value: project.id, label: project.name }))];
  if (initial?.project_id && !options.some(option => option.value === initial.project_id)) {
    options.push({ value: initial.project_id, label: initial.project_name ?? "原项目已移除" });
  }
  async function save() {
    if (busy || stale || conflicted || !valid) return;
    setBusy(true); setError("");
    const input: IdeaInput = { title: title.trim(), body, project_id: projectId === UNASSIGNED ? null : projectId };
    if (initial) { input.id = initial.id; input.revision = initial.revision; }
    try {
      const saved = await api.saveIdea(input);
      onSaved(saved);
      onClose();
    } catch (failure) {
      if (isConflict(failure)) { setConflicted(true); setError(conflictMessage); void ideasResource.refresh("catalog").catch(() => {}); }
      else setError(String(failure));
    } finally { setBusy(false); }
  }
  return <Modal title={initial ? "编辑想法" : "新建想法"} wide onClose={onClose} closeDisabled={busy}>
    {(stale || conflicted) && <Notice>{conflictMessage}</Notice>}
    {error && !conflicted && <Notice>{error}</Notice>}
    <form className="ui-form" onSubmit={event => { event.preventDefault(); void save(); }}>
      <div className="dialog-field"><label className="label bold" htmlFor={`${id}-title`}>标题</label>
        <input id={`${id}-title`} className="input" type="text" value={title} required data-dialog-autofocus disabled={busy}
          onChange={event => setTitle(event.target.value)} /></div>
      {titleTooLong && <Notice>标题最多 200 字符。</Notice>}
      <div className="settings-seg" role="group" aria-label="正文视图">
        <button type="button" className={bodyMode === "edit" ? "on" : ""} aria-pressed={bodyMode === "edit"}
          onClick={() => setBodyMode("edit")}>编辑</button>
        <button type="button" className={bodyMode === "preview" ? "on" : ""} aria-pressed={bodyMode === "preview"}
          onClick={() => setBodyMode("preview")}>预览</button>
      </div>
      {bodyMode === "edit" ? <div className="dialog-field"><label className="label bold" htmlFor={`${id}-body`}>正文（Markdown，可留空）</label>
        <textarea id={`${id}-body`} className="input textarea" rows={8} value={body} disabled={busy}
          onChange={event => setBody(event.target.value)} /></div> :
        <div className="dialog-field"><span className="label bold">正文预览</span>
          <div className="md-body idea-preview" role="region" aria-label="想法正文预览" tabIndex={0}>
            {body.trim() && !bodyTooLong
              ? <IdeaMarkdown body={body} />
              : !body.trim() ? <p className="muted">正文为空</p> : null}
          </div>
        </div>}
      {bodyTooLong && <Notice>正文最多 64 KiB。</Notice>}
      {projectError && <Notice tone="warning">读取项目失败。{projectError}</Notice>}
      <div className="dialog-field"><span className="label bold">项目</span>
        <CustomSelect ariaLabel="项目" value={projectId} options={options} disabled={busy} onChange={setProjectId}/></div>
      <DialogActions><button type="button" className="btn ghost" disabled={busy} onClick={onClose}>取消</button>
        <button type="submit" className="btn primary" disabled={busy || stale || conflicted || !valid}>保存</button></DialogActions>
    </form>
  </Modal>;
}

export function DeleteIdea({ idea, latest, onClose, onDeleted }: { idea: Idea; latest?: Idea; onClose: () => void; onDeleted: (id: string) => void }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [conflicted, setConflicted] = useState(false);
  const stale = !latest || latest.revision !== idea.revision;
  async function remove() {
    if (busy || stale || conflicted) return;
    setBusy(true); setError("");
    try { await api.deleteIdea(idea.id, idea.revision); onDeleted(idea.id); onClose(); }
    catch (failure) {
      if (isConflict(failure)) { setConflicted(true); setError(conflictMessage); void ideasResource.refresh("catalog").catch(() => {}); }
      else setError(String(failure));
    } finally { setBusy(false); }
  }
  return <Modal title="删除想法" onClose={onClose} closeDisabled={busy}>
    <p>确定删除「{idea.title}」吗？</p>
    {(stale || conflicted) && <Notice>{conflictMessage}</Notice>}
    {error && !conflicted && <Notice>{error}</Notice>}
    <DialogActions><button type="button" className="btn ghost" disabled={busy} onClick={onClose}>取消</button>
      <button type="button" className="btn danger" disabled={busy || stale || conflicted} onClick={() => void remove()}>确认删除</button></DialogActions>
  </Modal>;
}
