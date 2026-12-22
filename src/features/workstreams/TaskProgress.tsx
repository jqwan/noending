type Progress = { completed: number; total: number };
export default function TaskProgress({ counts, items }: { counts?: Progress; items?: {status:string}[] }) {
  const total = counts?.total ?? items?.length ?? 0;
  const done = counts?.completed ?? items?.filter(i => i.status === "completed").length ?? 0;
  if (!total) return null;
  return <span className="task-completion" data-complete={done === total}>
    <progress aria-label="事项完成进度" value={done} max={total}/>
    <span>已完成 {done} / {total}</span>
  </span>;
}
