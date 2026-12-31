import { useEffect, useMemo, useRef, useState } from "react";
import CompactPath from "../../components/CompactPath";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import { useLoadingDelay } from "../../hooks/useLoadingDelay";
import { gitApi, type GitDiff, type GitStatus } from "./gitApi";

export type DiffTarget = { path: string; staged: boolean };

const pageSize = 500;

// Count within ordinary unified hunks only, not file headers. Don't present a
// truncated patch, binary or combined merge diff as an exact line count.
function lineChanges(diff?: GitDiff) {
  if (!diff?.text || diff.binary || diff.truncated) return;
  let added = 0, removed = 0, active = false;
  for (const match of diff.text.matchAll(/^.*$/gm)) {
    const line = match[0];
    if (line.startsWith("@@@")) return;
    if (/^@@ -\d+(?:,\d+)? \+\d+(?:,\d+)? @@/.test(line)) active = true;
    else if (line.startsWith("diff ")) active = false;
    else if (active && line.startsWith("+")) added++;
    else if (active && line.startsWith("-")) removed++;
  }
  return added || removed ? { added, removed } : undefined;
}

// Even a byte-limited diff may contain hundreds of thousands of short lines.
function diffLines(text: string, count: number) {
  let before = 0, after = 0, inHunk = false;
  const lines = text.split("\n", count + 1);
  if (lines[lines.length - 1] === "") lines.pop();
  const rows = lines.slice(0, count).map((line, index) => {
    const hunk = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/.exec(line);
    let oldNumber, newNumber;
    let kind = "meta";
    if (hunk) {
      before = Number(hunk[1]);
      after = Number(hunk[2]);
      inHunk = true;
      kind = "hunk";
    } else if (line.startsWith("diff ")) {
      inHunk = false;
    } else if (inHunk && /^[+ -]/.test(line)) {
      if (line[0] !== "+") oldNumber = before++;
      if (line[0] !== "-") newNumber = after++;
      kind = line[0] === "+" ? "added" : line[0] === "-" ? "removed" : "context";
    }
    return <div key={index} className="git-diff-line" data-kind={kind}>
      <span aria-hidden="true">{oldNumber}</span><span aria-hidden="true">{newNumber}</span>
      <bdi dir="ltr">{line}</bdi>
    </div>;
  });
  return { rows, more: lines.length > count };
}

export default function GitDiffPreview({ projectId, rootId, target, status, visible, close }: {
  projectId: string; rootId: string; target: DiffTarget; status: GitStatus; visible: boolean; close: () => void;
}) {
  const { path, staged } = target;
  const [diff, setDiff] = useState<GitDiff>();
  const [error, setError] = useState("");
  const delayed = useLoadingDelay(!diff && !error);
  const content = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!visible) return;
    let current = true;
    gitApi.diff(projectId, rootId, path, staged).then(value => {
      if (current) { setDiff(value); setError(""); }
    }, reason => {
      if (current) { setDiff(undefined); setError(String(reason)); }
    });
    return () => { current = false; };
  }, [projectId, rootId, path, staged, visible, status]);
  useEffect(() => {
    if (content.current?.closest(".project-files")?.querySelector(".project-files-tree")?.getClientRects().length === 0) {
      content.current.focus();
    }
  }, []);
  const [count, setCount] = useState(pageSize);
  const changes = useMemo(() => lineChanges(diff), [diff]);
  const lines = useMemo(() => diff && !diff.binary && diff.text ? diffLines(diff.text, count) : null, [diff, count]);
  return <section className="project-files-preview" aria-label="差异预览">
    <div className="project-files-preview-header git-diff-heading">
      <button className="btn ghost small icon-button" aria-label="返回变更列表" title="返回变更列表" onClick={close}>
        <Icon name="arrowLeft" />
      </button>
      <span className="small muted">{staged ? "已暂存" : "未暂存"}</span>
      <CompactPath path={path} />
      {changes && <span className="small git-line-totals" aria-label={`新增 ${changes.added} 行，删除 ${changes.removed} 行`}>
        <span>+{changes.added}</span><span>−{changes.removed}</span>
      </span>}
    </div>
    {diff?.truncated && <Notice tone="warning">差异过长，仅显示部分内容。</Notice>}
    <div className="project-files-content git-diff" data-citation={path} tabIndex={0} ref={content} role="region" aria-label="文件差异"
      onKeyDown={event => {
        if (event.key === "Backspace" && !event.nativeEvent.isComposing) { event.preventDefault(); close(); }
      }}>
      {error ? <Notice>{error}</Notice> : lines ? <>
        <div className="project-files-lines">{lines.rows}</div>
        {lines.more && <button type="button" className="btn small" onClick={() => setCount(n => n + pageSize)}>显示更多差异</button>}
      </>
        : <div className="git-diff-note muted">{diff ? diff.binary ? "二进制文件，无法显示文本差异" : "没有可显示的文本差异"
          : delayed ? "正在读取差异…" : null}</div>}
    </div>
  </section>;
}
