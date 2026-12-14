import { useState } from "react";
import Icon from "../components/Icon";
import type { FileRequest, MobileApi } from "./contracts";
import { useRead } from "./hooks";

type Props = {
  id: string; memory: Map<string, FileRequest>; load: NonNullable<MobileApi["files"]>;
  onError: (error: unknown) => void;
};

export default function ProjectBrowser(props: Props) {
  const { memory, id } = props;
  const [query, setQuery] = useState(() => memory.get(id));
  function navigate(next?: FileRequest) {
    if (next) memory.set(id, next);
    else memory.delete(id);
    setQuery(next);
  }
  return <section className="remote-files">
    <button className="btn ghost" aria-expanded={!!query} onClick={() => navigate(query ? undefined : { action: "roots" })}>
      <Icon name={query ? "folderOpen" : "folder"} />项目文件<Icon name={query ? "chevronDown" : "chevronRight"} />
    </button>
    {query && <BrowserPage key={JSON.stringify(query)} {...props} query={query} navigate={navigate} />}
  </section>;
}

function BrowserPage({ id, query, navigate, load, onError }: Props & {
  query: FileRequest; navigate: (next: FileRequest) => void;
}) {
  const [revision, setRevision] = useState(0);
  const { data, error } = useRead(() => load(id, query), revision, onError);
  const directory = query.action !== "roots" ? query : undefined;
  const up: FileRequest = directory?.path.length
    ? { action: "list", root: directory.root, path: directory.path.slice(0, -1) }
    : { action: "roots" };
  return <div className="remote-browser">
    <div className="remote-browser-path">
      {directory && <button className="btn ghost icon-button" aria-label="上级目录" onClick={() => navigate(up)}><Icon name="arrowLeft" /></button>}
      <span className="truncate">{directory ? directory.path.join(" / ") || "根目录" : "项目目录"}</span>
      <button className="btn ghost icon-button" aria-label="刷新文件" onClick={() => setRevision(n => n + 1)}><Icon name="refresh" /></button>
    </div>
    {error ? <p role="alert">{error}</p> : !data ? <p>正在读取…</p> : <>
      {data.roots?.map((root, index) => <button className="btn ghost" key={root.id} onClick={() => navigate({ action: "list", root: root.id, path: [] })}>
        <Icon name="folder" />{index + 1} · {root.name}
      </button>)}
      {directory && data.entries?.map(entry => <button className="btn ghost" key={entry.name}
        disabled={entry.kind === "unavailable"} onClick={() => navigate({
          action: entry.kind === "directory" ? "list" : "read", root: directory.root, path: [...directory.path, entry.name],
        })}><Icon name={entry.kind === "directory" ? "folder" : "file"} /><span className="truncate">{entry.name}</span></button>)}
      {data.roots?.length === 0 && <p>暂无可预览目录</p>}
      {data.entries?.length === 0 && <p>空目录</p>}
      {directory?.cursor && <button className="btn" onClick={() => navigate({ ...directory, cursor: undefined })}>回到首页</button>}
      {directory && data.next_cursor && <button className="btn" onClick={() => navigate({ ...directory, cursor: data.next_cursor! })}>下一页</button>}
      {data.kind === "binary" && <p>二进制文件无法预览</p>}
      {data.kind === "text" && <pre>{data.text || "空文件"}</pre>}
      {data.truncated && <p>仅预览前 1 MiB</p>}
    </>}
  </div>;
}
