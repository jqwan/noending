import { taskDate } from "../../taskDate";
import { useMemo, useState } from "react";
import Markdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { ActionDialog, ReadFailure } from "../../components/ActionDialog";
import CustomSelect from "../../components/CustomSelect";
import { DetailContent, DetailList, DetailListRow, DetailLoading, DetailSection } from "../../components/DetailSection";
import DialogActions from "../../components/DialogActions";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import { copyToClipboard, timeAgo } from "../../components/common";
import { showToast } from "../../components/Toast";
import { useViewState } from "../../hooks/useViewState";
import { MD_COMPONENTS } from "../sessions/SessionMessage";
import { useSpaceQuery, useTaskWrite, type DocumentPage, type DocumentView, type Overview } from "./taskSpace";

type DocTarget = {id: string; version?: number};
type Props = {taskId: string; task?: Overview; archived: boolean};

function Preview({ body }: {body: string}) {
  return <DetailContent label="文档正文" className="md-body">
    <Markdown skipHtml remarkPlugins={[remarkGfm]} components={MD_COMPONENTS}>{body}</Markdown>
  </DetailContent>;
}

export function LockedEvidence({taskId, id, version}: {taskId:string; id:string; version:number}) {
  const result = useSpaceQuery<DocumentView>(taskId, {kind:"document", id, version});
  const doc = result.value;
  if (result.error) return <ReadFailure message={result.error} retry={result.retry}/>;
  if (!doc) return <DetailLoading>读取证据…</DetailLoading>;
  return <div className="flow-fields">
    <div className="flow-meta"><b>{doc.title}</b><span>提交时 v{doc.version}</span>
      {doc.version !== doc.current_version && <span>最新 v{doc.current_version}</span>}</div>
    <Preview body={doc.body}/>
  </div>;
}

export default function TaskDocuments(props: Props) {
  const { taskId, task, archived } = props;
  const [target, setTarget] = useViewState<DocTarget | null>("task.doc." + taskId, null);
  const [editing, setEditing] = useState<DocumentView | "new">();
  const [saved, setSaved] = useState(0);
  const [search, setSearch] = useState("");
  const [{ offset, snapshot }, setPage] = useState<{offset: number; snapshot?: number}>({offset: 0});
  const limit = 20;
  const docs = useSpaceQuery<DocumentPage>(taskId, {kind:"documents", search:search.trim(), limit, offset, snapshot}, task?.updated_at + "-" + saved);

  const openSaved = (id: string) => {
    setTarget({id});
    setSaved(n => n+1);
    setSearch("");
    setPage({offset:0});
  };
  return <>
    <DetailSection sectionId="documents" label="共享文档" title={<><Icon name="folderOpen"/>共享文档</>}
      actions={!archived && <button type="button" className="btn ghost small icon-button" title="新建文档" aria-label="新建文档" onClick={() => setEditing("new")}><Icon name="plus"/></button>}>
      <input type="search" aria-label="搜索文档" placeholder="搜索标题或正文…" value={search}
        onChange={e => {setSearch(e.target.value); setPage({offset:0});}}/>
      {docs.error ? <ReadFailure message={docs.error} retry={docs.retry}/> : !docs.value ? <DetailLoading>正在读取文档…</DetailLoading>
        : docs.value.items.length === 0 ? <p className="detail-empty">{search || offset ? "没有匹配的文档" : "还没有共享文档"}</p>
        : <DetailList compact label="共享文档列表">
          {docs.value.items.map(d => <DetailListRow key={d.id} icon={<Icon name="file"/>}
            title={d.title} description={d.summary} onOpen={() => setTarget({id:d.id})}
            meta={<>
              <span>{timeAgo(d.updated_at)}</span>
              {target?.id === d.id && target.version && target.version !== d.version
                ? <><span className="badge accent">查看中 v{target.version}</span><span className="badge">最新 v{d.version}</span></>
                : <span className={target?.id === d.id ? "badge accent" : "badge"}>v{d.version}</span>}
            </>}/>)}
        </DetailList>}
      {(offset > 0 || docs.value?.more) && <div className="flow-buttons">
        <button className="btn small" disabled={!offset} onClick={() => setPage({offset:offset-limit, snapshot:offset > limit ? snapshot : undefined})}>上一页</button>
        <button className="btn small" disabled={!docs.value?.more} onClick={() => setPage({offset:offset+limit, snapshot:docs.value?.snapshot})}>下一页</button>
      </div>}
    </DetailSection>
    {target && <Reader {...props} key={target.id} target={target} setTarget={setTarget}
      saved={saved} onSaved={openSaved} edit={setEditing}/>}
    {editing && !archived && <Editor taskId={taskId} task={task} doc={editing === "new" ? undefined : editing}
      onClose={() => setEditing(undefined)} onSaved={openSaved}/>}
  </>;
}

function Reader({taskId, task, archived, target, setTarget, edit, onSaved, saved}: Props & {
  target: DocTarget; setTarget: (target: DocTarget | null) => void; edit: (doc: DocumentView) => void;
  saved: number; onSaved: (id: string) => void;
}) {
  const write = useTaskWrite(taskId);
  const [restore, setRestore] = useState<DocumentView>();
  const result = useSpaceQuery<DocumentView>(taskId, {kind:"document", ...target}, task?.updated_at + "-" + saved);
  const doc = result.value;
  if (result.error) return <ReadFailure message={result.error} retry={result.retry}/>;
  if (!doc) return <DetailLoading>正在读取正文…</DetailLoading>;
  const current = doc.current_version === doc.version;
  return <DetailSection sectionId="reader" label="文档" title={<><Icon name="file"/><span>{doc.title}</span></>}
    actions={<>
      {!archived && doc.can_edit && (current ? <button className="btn ghost small icon-button" title="编辑文档" aria-label="编辑文档" onClick={() => edit(doc)}><Icon name="edit"/></button>
        : <button className="btn ghost small" onClick={() => setRestore(doc)}><Icon name="undo"/>恢复为新版</button>)}
      <button className="btn ghost small icon-button" title="复制 Markdown" aria-label="复制 Markdown"
        onClick={async () => showToast(await copyToClipboard(doc.body) ? "已复制正文" : "复制失败")}><Icon name="copy"/></button>
      <button className="btn ghost small icon-button" title="关闭文档" aria-label="关闭文档" onClick={() => setTarget(null)}><Icon name="close"/></button>
    </>}>
    <div className="flow-filters">
      <CustomSelect value={String(doc.version)} ariaLabel="文档版本" onChange={v => setTarget({id:doc.id,version:Number(v)})}
        options={doc.versions.map(v => ({value:String(v.version),label:"v" + v.version + (v.version === doc.current_version ? "（最新）" : "") + " " + (v.summary || taskDate(v.created_at))}))}/>
      <span className="muted small flow-wrap" title={doc.author || "用户"}>{doc.author?.slice(0,8) || "用户"} · {taskDate(doc.updated_at)}</span>
      {!current && <button type="button" className="btn small ghost" onClick={() => setTarget({id:doc.id})}>返回最新版</button>}
    </div>
    {!!doc.item_ids.length && <div className="flow-meta">关联事项 {doc.item_ids.map(id => <span className="badge" key={id}>{task?.items.find(row => row.id === id)?.title || "事项不可用"}</span>)}</div>}
    {current ? <Preview body={doc.body}/> : <Compare taskId={taskId} doc={doc}/>}
    {restore && <ActionDialog title="恢复文档版本" onClose={() => setRestore(undefined)}>{({busy,onCancel,run}) => <>
      <p>将 v{restore.version} 的正文和事项关联保存为新版，保留所有历史版本。</p>
      <DialogActions><button className="btn" disabled={busy} onClick={onCancel}>取消</button>
        <button className="btn primary" disabled={busy} onClick={() => run(async () => {
          await write({kind:"restore_document",id:restore.id,version:restore.version,base_version:restore.current_version});
          onSaved(restore.id);
        })}>确认恢复</button>
      </DialogActions>
    </>}</ActionDialog>}
  </DetailSection>;
}

function Compare({taskId, doc}: {taskId: string; doc: DocumentView}) {
  const latest = useSpaceQuery<DocumentView>(taskId,{kind:"document",id:doc.id,version:doc.current_version});
  return <div className="flow-compare">
    <div><p className="small muted">选中版本 · v{doc.version}</p><Preview body={doc.body}/></div>
    <div><p className="small muted">最新版本 · v{doc.current_version}</p>
      {latest.error ? <ReadFailure message={latest.error} retry={latest.retry}/> : latest.value && <Preview body={latest.value.body}/>}
    </div>
  </div>;
}

function Editor({ taskId, task, doc, onClose, onSaved }: {
  taskId: string; task?: Overview; doc?: DocumentView; onClose: () => void; onSaved: (id: string) => void;
}) {
  const write = useTaskWrite(taskId);
  const [title, setTitle] = useState(doc?.title ?? "");
  const [summary, setSummary] = useState("");
  const [body, setBody] = useState(doc?.body ?? "");
  const [links, setLinks] = useState(doc?.item_ids ?? []);
  const [preview, setPreview] = useState(false);
  const orphan = useMemo(() => task && links.filter(id => !task.items.some(row => row.id === id)), [task, links]);
  return <ActionDialog wide title={doc ? "编辑文档" : "新建文档"} onClose={onClose}>{({busy,run,onCancel}) =>
    <form className="ui-form" onSubmit={e => {
      e.preventDefault();
      run(async () => {
        const result = await write({ kind:"save_document", ...(doc && {id:doc.id,base_version:doc.version}),
          title:title.trim(), body, summary:summary.trim(), item_ids:links });
        onSaved(result.id!);
      });
    }}>
      <span className="small muted">可查看本任务的会话均可阅读这份文档及历史版本。</span>
      <fieldset disabled={busy} className="flow-fields">
        <input type="text" required aria-label="文档标题" placeholder="文档标题" value={title} data-dialog-autofocus onChange={e => setTitle(e.target.value)}/>
        <div className="flow-buttons">
          <button type="button" className="btn small" aria-pressed={preview} onClick={() => setPreview(!preview)}>{preview ? "继续编辑" : "预览"}</button>
          <button type="button" className="btn small ghost" onClick={async () => showToast(await copyToClipboard(body) ? "已复制草稿" : "复制失败")}>复制草稿</button>
        </div>
        {preview ? <Preview body={body}/> : <textarea rows={12} aria-label="文档正文" placeholder="Markdown 正文" className="mono" value={body} onChange={e => setBody(e.target.value)}/>}
        <input type="text" aria-label="变更说明" placeholder="变更说明（可选）" value={summary} onChange={e => setSummary(e.target.value)}/>
        {task && task.items.length > 0 && <details>
          <summary>关联事项（{links.length}）</summary>
          <DetailList label="选择关联事项">
            {task.items.map(item => <label key={item.id} className="flow-link"><input type="checkbox" checked={links.includes(item.id)}
              onChange={e => setLinks(e.target.checked ? [...links,item.id] : links.filter(id => id !== item.id))}/>{item.title}</label>)}
          </DetailList>
        </details>}
        {!!orphan?.length && <Notice tone="warning">部分关联事项已删除。<button type="button" className="btn small" onClick={() => setLinks(links.filter(id => !orphan.includes(id)))}>移除失效关联</button></Notice>}
      </fieldset>
      <DialogActions>
        <button type="button" className="btn" disabled={busy} onClick={onCancel}>取消</button>
        <button className="btn primary" disabled={busy || !title.trim() || !body.trim() || !!orphan?.length}>{busy ? "保存中…" : "保存文档"}</button>
      </DialogActions>
    </form>}
  </ActionDialog>;
}
