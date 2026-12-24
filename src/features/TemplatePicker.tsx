import { useId, useState, type ReactNode } from "react";
import { ReadFailure } from "../components/ActionDialog";
import { SearchField } from "../components/BoardToolbar";
import { Modal } from "../components/common";
import { DetailLoading } from "../components/DetailSection";
import DialogActions from "../components/DialogActions";
import DialogChoice from "../components/DialogChoice";

type Choice<T> = {
  id: string;
  name: string;
  content: string;
  summary?: string;
  draft: T;
};

export default function TemplatePicker<T>({ label, icon, rows, error, retry, preview, onClose, onFill, actions, busy, feedback }: {
  label: string;
  icon: "clock" | "file";
  rows?: Choice<T>[];
  error: string;
  retry: () => void;
  preview: (draft: T) => ReactNode;
  onClose: () => void;
  busy?: boolean;
  feedback?: ReactNode;
} & ({ onFill: (draft: T) => void; actions?: never } | { actions: (draft?: T) => ReactNode; onFill?: never })) {
  const group = useId();
  const [query, setQuery] = useState("");
  const [selectedId, setSelectedId] = useState("");
  const term = query.trim().toLocaleLowerCase();
  const matches = rows?.filter(row => [row.name, row.content, row.summary ?? ""]
    .some(field => field.toLocaleLowerCase().includes(term)));
  const selected = matches?.find(row => row.id === selectedId);

  return <Modal title={`选择${label}`} onClose={onClose} closeDisabled={busy}>
    <div className="dialog-picker">
      <SearchField label={`搜索${label}`} placeholder="搜索名称或内容" value={query}
        onChange={setQuery} disabled={busy} dialogAutoFocus />
      {error && <ReadFailure message={error} retry={retry} />}
      {!rows && !error && <DetailLoading>正在读取模板…</DetailLoading>}
      {matches?.length === 0 && <p className="detail-empty">
        {term ? "没有匹配的模板。" : `暂无可用的${label}。`}
      </p>}
      {!!matches?.length && <div className="dialog-picker-list" role="radiogroup" aria-label={`可用${label}`} tabIndex={0}>
        {matches.map(row => <DialogChoice key={row.id} name={row.name} type="radio" group={group}
          icon={icon} disabled={busy} checked={selectedId === row.id} onChange={() => setSelectedId(row.id)}
          description={row.summary} />)}
      </div>}
      {selected && <div className="dialog-field">
        <span className="label bold">模板内容预览</span>
        {preview(selected.draft)}
      </div>}
    </div>
    {feedback}
    <DialogActions>
      <button type="button" className="btn" onClick={onClose} disabled={busy}>取消</button>
      {actions ? actions(selected?.draft) : (
        <button type="button" className="btn primary" disabled={!selected}
          onClick={() => { if (selected) onFill(selected.draft); }}>填入草稿</button>
      )}
    </DialogActions>
  </Modal>;
}
