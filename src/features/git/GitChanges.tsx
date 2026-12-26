import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Modal, submitsOnEnter } from "../../components/common";
import CompactPath from "../../components/CompactPath";
import CustomSelect from "../../components/CustomSelect";
import DialogActions from "../../components/DialogActions";
import EmptyState from "../../components/EmptyState";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import { useViewState } from "../../hooks/useViewState";
import { gitApi, type GitAction, type GitStatus } from "./gitApi";
import GitDiffPreview, { type DiffTarget } from "./GitDiffPreview";
import { hasChange, isConflict } from "./useFileGit";

const labels: Record<string, string> = { M: "修改", A: "新增", D: "删除", R: "重命名", C: "复制", T: "类型变化", U: "冲突", "?": "未跟踪" };

export function GitMark({ code }: { code?: string }) {
  if (!code) return null;
  const letter = code[code.length - 1];
  const name = code === "•" ? "目录有变更" : labels[letter] ?? code;
  return <span className="git-mark" data-code={letter} title={name} aria-label={name}>{code === "??" ? "?" : code}</span>;
}

export default function GitChanges({ projectId, scopeKey, rootId, status, visible, loading, refresh }: {
  projectId: string; scopeKey: string; rootId: string; status: GitStatus; visible: boolean;
  loading: boolean; refresh: (tree: boolean) => void;
}) {
  const [selected, select] = useState<DiffTarget | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [dialog, setDialog] = useState<"create" | DiffTarget | null>(null);
  const draftKey = JSON.stringify([projectId, scopeKey, rootId, status.branch]);
  const [message, setMessage] = useViewState(`git.commit.${draftKey}`, "");
  const [branch, setBranch] = useViewState(`git.branch.${draftKey}`, "");
  const origin = useRef<HTMLButtonElement | null>(null);
  const { changes, upstream, ahead, behind, head } = status;
  // Never confirm an operation against a different branch or commit after a refresh.
  useEffect(() => { setDialog(null); }, [head, status.branch, visible]);
  const dirty = changes.length > 0 || status.truncated;
  const disabled = busy || loading;
  const target = selected && changes.some(c => c.path === selected.path && hasChange(c, selected.staged)) ? selected : null;
  const current = status.branch || (head ? `分离 HEAD · ${head.slice(0, 8)}` : "尚无提交");
  const branches = Array.from(new Set([status.branch, ...status.branches]));

  async function run(input: GitAction) {
    if (disabled) return;
    setBusy(true);
    setError("");
    setDialog(null);
    try {
      await gitApi.run(projectId, rootId, { ...input, head });
      if (input.action === "commit") setMessage("");
      if (input.action === "create") setBranch("");
      select(null);
    } catch (reason) {
      setError(String(reason));
    } finally {
      setBusy(false);
      refresh(["discard", "switch", "create", "pull"].includes(input.action));
    }
  }

  return <div className="project-files git-changes" data-reading={!!target} data-empty={!target}>
    <div className="project-files-tree git-list" tabIndex={-1} role="region" aria-label="Git 变更" aria-busy={busy}>
      <div className="git-branches">
        <CustomSelect ariaLabel="当前分支" prefix={<Icon name="git" />} value={status.branch}
          options={branches.map(value => ({ value, label: value || current, disabled: value === status.branch }))}
          title={dirty ? "先提交或处理变更再切换分支" : current} disabled={disabled || dirty || branches.length < 2}
          onChange={branch => void run({ action: "switch", branch })} />
        <button type="button" className="btn ghost small icon-button" title={dirty ? "处理变更后再新建分支" : "新建并切换分支"}
          aria-label="新建分支" disabled={disabled || dirty || !head} onClick={() => setDialog("create")}><Icon name="gitPlus" /></button>
        <div className="git-sync">
          <button type="button" className="btn ghost small" disabled={disabled || dirty || !status.branch || !head}
            title={dirty ? "请先处理变更" : "拉取（仅快进）"} onClick={() => void run({ action: "pull" })}>
            <Icon name="arrowDown" />拉取{behind > 0 && ` ${behind}`}
          </button>
          <button type="button" className="btn ghost small" disabled={disabled || !status.branch || !head}
            title="推送当前分支" onClick={() => void run({ action: "push" })}>
            <Icon name="arrowUp" />推送{ahead > 0 && ` ${ahead}`}
          </button>
        </div>
      </div>
      <div className="git-tracking small muted">{!head ? "尚无提交" : !status.branch ? "HEAD 已分离" : upstream
        ? <><bdi>{upstream}</bdi> · 领先 {ahead}，落后 {behind}</> : "未设置上游分支"}</div>
      {busy && <span className="small muted" role="status">正在执行 Git 操作…</span>}
      {error && <Notice>{error}</Notice>}
      {status.truncated && <Notice tone="warning">变更列表已截断，可能还有其他文件。</Notice>}
      {!dirty && <EmptyState title="工作区干净" />}
      {[true, false].map(staged => {
        const group = changes.filter(c => hasChange(c, staged));
        if (!group.length) return null;
        return <section key={String(staged)} className="git-group">
          <h3>{staged ? "已暂存" : "未暂存"} <span className="muted">{group.length}</span></h3>
          <ul>{group.map(change => {
            const { path, old_path } = change;
            const code = isConflict(change) ? "U" : staged ? change.index : change.worktree;
            const label = old_path ? `${old_path} → ${path}` : path;
            const action = staged ? "取消暂存" : "暂存";
            return <li key={path} className="git-change">
              <button type="button" className="btn ghost small git-change-path" title={label}
                aria-label={`查看${staged ? "已暂存" : "未暂存"}差异 ${label}`}
                aria-current={target?.path === path && target.staged === staged || undefined}
                onClick={event => { origin.current = event.currentTarget; select({ path, staged }); }}>
                <GitMark code={code} /><CompactPath path={label} />
              </button>
              {!staged && change.index !== "?" && ["M", "D", "T"].includes(code) &&
                <button type="button" className="btn ghost small icon-button" title="放弃未暂存修改" aria-label={`放弃修改 ${path}`}
                  disabled={disabled} onClick={() => setDialog({ path, staged })}><Icon name="undo" /></button>}
              <button type="button" className="btn ghost small icon-button" title={action} aria-label={`${action} ${path}`} disabled={disabled}
                onClick={() => void run({ action: staged ? "unstage" : "stage", path })}>
                <Icon name={staged ? "minus" : "plus"} />
              </button>
            </li>;
          })}</ul>
        </section>;
      })}
      {changes.some(c => hasChange(c, true)) && <div className="git-commit">
        <textarea rows={2} disabled={busy} aria-label="提交说明" placeholder="提交说明" value={message}
          onChange={event => setMessage(event.target.value)} />
        <button type="button" className="btn small primary" disabled={disabled || !message.trim() || status.truncated || changes.some(isConflict)}
          onClick={() => void run({ action: "commit", message })}>提交已暂存</button>
      </div>}
    </div>
    {target && <GitDiffPreview key={JSON.stringify(target)} {...{ projectId, rootId, target, status, visible }}
      close={() => { select(null); requestAnimationFrame(() => origin.current?.focus()); }} />}
    {dialog && visible && createPortal(<Modal title={dialog === "create" ? "新建分支" : "放弃未暂存修改？"} onClose={() => setDialog(null)}>
      {dialog === "create" ? <label className="dialog-field">分支名称
        <input data-dialog-autofocus value={branch} onChange={event => setBranch(event.target.value)}
          onKeyDown={event => { if (submitsOnEnter(event) && branch.trim()) void run({ action: "create", branch: branch.trim() }); }} />
      </label> : <p className="git-confirm">将从暂存区恢复 <bdi>{dialog.path}</bdi>，未暂存修改将丢失。此操作无法撤销。</p>}
      <DialogActions>
        <button type="button" className="btn" onClick={() => setDialog(null)}>取消</button>
        {dialog === "create" ? <button type="button" className="btn primary" disabled={!branch.trim() || disabled}
          onClick={() => void run({ action: "create", branch: branch.trim() })}>创建并切换</button>
          : <button type="button" className="btn danger" disabled={disabled}
            onClick={() => void run({ action: "discard", path: dialog.path })}>确认放弃</button>}
      </DialogActions>
    </Modal>, document.body)}
  </div>;
}
