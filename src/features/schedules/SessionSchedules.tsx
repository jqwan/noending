import { useEffect, useId, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "../../api";
import type { ScheduleTemplate, SessionSchedule } from "../../types";
import { ActionDialog, ReadFailure } from "../../components/ActionDialog";
import { DetailList, DetailListRow, DetailLoading, DetailSection } from "../../components/DetailSection";
import { SearchField } from "../../components/BoardToolbar";
import DialogActions from "../../components/DialogActions";
import DialogChoice from "../../components/DialogChoice";
import { showToast } from "../../components/Toast";
import Icon from "../../components/Icon";
import { useResourceRead } from "../../hooks/useResourceRead";
import { useTerminalResumeStates } from "../sessions/useTerminalResumeStates";
import { ConfirmAction, frequencyLabel, IconAction, ScheduleForm, ScheduleTiming } from "./ScheduleForm";
import { scheduleTemplates, sessionSchedules } from "./resources";

type Edit =
  | { mode: "pick" }
  | { mode: "edit"; task?: SessionSchedule; source?: ScheduleTemplate }
  | { mode: "delete"; task: SessionSchedule };

export default function SessionSchedules({ sessionId }: { sessionId: string }) {
  const availability = useTerminalResumeStates([sessionId])[sessionId];
  const canAdd = availability?.available === true;
  const tasks = useResourceRead(sessionSchedules, sessionId);
  const [edit, setEdit] = useState<Edit | null>(null);
  const [changing, setChanging] = useState<ReadonlySet<string>>(() => new Set());
  const refresh = () => sessionSchedules.refresh(sessionId).catch(() => {
    tasks.retry();
    return undefined;
  });
  async function changeSchedule(task: SessionSchedule, action: "toggle" | "trigger") {
    const enable = task.next_at === null;
    setChanging(current => new Set(current).add(task.id));
    try {
      if (action === "trigger") showToast(await api.triggerSessionSchedule(sessionId, task.id));
      else await api.setSessionScheduleEnabled(sessionId, task.id, enable);
    } catch (failure) {
      showToast(`${action === "trigger" ? "触发" : enable ? "启用" : "暂停"}指令失败：${String(failure)}`);
    } finally {
      await refresh();
      setChanging(current => {
        const remaining = new Set(current);
        remaining.delete(task.id);
        return remaining;
      });
    }
  }
  useEffect(() => {
    let active = true;
    const reload = () => {
      if (active) void sessionSchedules.refresh(sessionId).catch(() => {});
    };
    // Receiving mail can also deliver a due instruction before the timer ticks.
    const subscriptions = [
      listen<string>("session-schedules-changed", ({ payload }) => { if (payload === sessionId) reload(); }),
      listen("cli-data-changed", reload),
    ].map(subscription => subscription.catch(() => {}));
    return () => {
      active = false;
      for (const subscription of subscriptions) void subscription.then(stop => stop?.());
    };
  }, [sessionId]);
  return (<>
    <DetailSection
      sectionId="schedules"
      label="指令"
      title={
        <>
          <Icon name="clock" />
          指令{tasks.value?.length ? `（${tasks.value.length}）` : ""}
        </>
      }
      actions={
        <>
          <IconAction disabled={!canAdd} label="从模板添加指令" icon="adopt" onClick={() => setEdit({ mode: "pick" })} />
          <IconAction disabled={!canAdd} label="新建指令" icon="plus" onClick={() => setEdit({ mode: "edit" })} />
        </>
      }
    >
      {!availability && tasks.value && <DetailLoading>正在检查内嵌终端可用性…</DetailLoading>}
      {availability && !canAdd && <p className="detail-empty">{availability.reason ?? "此会话目前无法在内嵌终端续接。"}</p>}
      {tasks.error && <ReadFailure message={tasks.error} retry={tasks.retry} />}
      {!tasks.value && !tasks.error && <DetailLoading>正在读取指令…</DetailLoading>}
      {canAdd && tasks.value?.length === 0 && <p className="detail-empty">点击「＋」新建，或点击导入图标从模板添加。</p>}
      {!!tasks.value?.length && (
        <DetailList label="会话指令">
          {tasks.value.map((task) => {
            const enabled = task.next_at !== null;
            const manualOnly = task.definition.frequency == null;
            const busy = changing.has(task.id);
            return (
              <DetailListRow
                key={task.id}
                icon={<Icon name="clock" />}
                title={task.definition.name}
                onOpen={() => setEdit({ mode: "edit", task })}
                description={<ScheduleTiming schedule={task} />}
                actions={
                  <>
                    <IconAction label={`立即触发一次：${task.definition.name}`} icon="bolt" disabled={busy || !canAdd}
                      onClick={() => void changeSchedule(task, "trigger")} />
                    {!manualOnly && <IconAction label={`${enabled ? "暂停" : "启用"}${task.definition.name}`}
                      icon={enabled ? "pause" : "play"} disabled={busy || task.finished || (!enabled && !canAdd)}
                      onClick={() => void changeSchedule(task, "toggle")} />}
                    <IconAction label={`删除${task.definition.name}`} icon="trash" disabled={busy}
                      onClick={() => setEdit({ mode: "delete", task })} />
                  </>
                }
              />
            );
          })}
        </DetailList>
      )}
    </DetailSection>
    {edit?.mode === "pick" && (
      <TemplatePicker onClose={() => setEdit(null)} onPick={(source) => setEdit({ mode: "edit", source })} />
    )}
    {edit?.mode === "edit" && (
      <ScheduleEditor
        key={edit.task?.id ?? edit.source?.id ?? "new"}
        sessionId={sessionId}
        task={tasks.value?.find(task => task.id === edit.task?.id) ?? edit.task}
        source={edit.source}
        onClose={() => setEdit(null)}
        onSaved={refresh}
      />
    )}
    {edit?.mode === "delete" && (
      <ActionDialog title="删除指令" onClose={() => setEdit(null)}>
        {({ busy, onCancel, run }) => <ConfirmAction busy={busy} onCancel={onCancel} label="删除指令" danger
          onConfirm={() => run(async () => {
            await api.deleteSessionSchedule(sessionId, edit.task.id);
            void refresh();
          })}>删除「{edit.task.definition.name}」？此会话将停止接收这条指令的提示词。</ConfirmAction>}
      </ActionDialog>
    )}
  </>);
}

function TemplatePicker({ onClose, onPick }: { onClose: () => void; onPick: (source: ScheduleTemplate) => void }) {
  const { value, error, retry } = useResourceRead(scheduleTemplates, "catalog");
  const [query, setQuery] = useState("");
  const [selectedId, setSelectedId] = useState("");
  const group = useId();
  const term = query.trim().toLocaleLowerCase();
  const rows = value?.filter(({ definition }) => [definition.name, definition.description]
    .some(field => field.toLocaleLowerCase().includes(term)));
  const selected = rows?.find(row => row.id === selectedId);
  return (
    <ActionDialog title="从模板添加指令" onClose={onClose}>
      {({ onCancel }) => (
        <>
          <div className="dialog-picker">
            <SearchField label="搜索指令模板" placeholder="搜索模板名称或提示词" value={query}
              onChange={setQuery} dialogAutoFocus />
            {error && <ReadFailure message={error} retry={retry} />}
            {!value && !error && <DetailLoading>正在读取模板…</DetailLoading>}
            {rows?.length === 0 && <p className="detail-empty">
              {term ? "没有匹配的模板。" : "可在「会话 → 指令模板」新建模板。"}
            </p>}
            {!!rows?.length && <div className="dialog-picker-list" role="radiogroup" aria-label="可用指令模板" tabIndex={0}>
              {rows.map(row => <DialogChoice key={row.id} name={row.definition.name} type="radio"
                group={group} icon="clock" checked={selectedId === row.id} onChange={() => setSelectedId(row.id)}
                status={<span className="badge">{frequencyLabel(row.definition.frequency)}</span>}
                description={row.definition.description} />)}
            </div>}
          </div>
          <DialogActions>
            <button type="button" className="btn" onClick={onCancel}>取消</button>
            <button type="button" className="btn primary" disabled={!selected}
              onClick={() => { if (selected) onPick(selected); }}>继续</button>
          </DialogActions>
        </>
      )}
    </ActionDialog>
  );
}

function ScheduleEditor({
  sessionId,
  task,
  source,
  onClose,
  onSaved,
}: {
  sessionId: string;
  task?: SessionSchedule;
  source?: ScheduleTemplate;
  onClose: () => void;
  onSaved: () => Promise<SessionSchedule[] | undefined>;
}) {
  const templates = useResourceRead(scheduleTemplates, "catalog");
  const original = source ?? templates.value?.find((t) => t.id === task?.template_id);
  const [restored, setRestored] = useState(0);
  const [templateAction, setTemplateAction] = useState<"publish" | "copy" | null>(null);
  const actionTitle = templateAction === "copy" ? "另存为模板" : "更新来源模板";
  return (<>
    <ActionDialog title={task ? "编辑指令" : source ? "添加指令" : "新建指令"} onClose={onClose}>
      {({ busy, onCancel, run }) => (
        <ScheduleForm
          key={restored}
          initial={restored ? original?.definition : (task?.definition ?? source?.definition)}
          saveLabel={source ? "添加到会话" : "保存"}
          activeSchedule={!task || task.next_at !== null || task.definition.frequency == null}
          busy={busy}
          onCancel={onCancel}
          onSave={(definition) =>
            run(async () => {
              await api.saveSessionSchedule(
                sessionId,
                task?.id ?? null,
                definition,
                original?.id ?? task?.template_id ?? null,
              );
              void onSaved();
            })
          }
        >
          {original && <p className="schedule-template-source muted small"><Icon name="file" />
            <span>来源模板 · {original.definition.name}</span>
          </p>}
          {task && (
            <div className="toolbar schedule-template-actions">
              {original && (
                <>
                  <button
                    type="button"
                    className="btn small"
                    disabled={busy}
                    onClick={() => setRestored((n) => n + 1)}
                  >
                    从模板恢复
                  </button>
                  <button
                    type="button"
                    className="btn small"
                    disabled={busy}
                    onClick={() => setTemplateAction("publish")}
                  >
                    更新来源模板
                  </button>
                </>
              )}
              <button
                type="button"
                className="btn small"
                disabled={busy}
                onClick={() => setTemplateAction("copy")}
              >
                另存为模板
              </button>
            </div>
          )}
        </ScheduleForm>
      )}
    </ActionDialog>
    {task && templateAction && <ActionDialog title={actionTitle} onClose={() => setTemplateAction(null)}>
      {({ busy, onCancel, run }) => <ConfirmAction busy={busy} onCancel={onCancel} label={actionTitle}
        onConfirm={() => run(async () => {
          await api.publishSessionSchedule(sessionId, task.id, templateAction === "copy");
          void scheduleTemplates.refresh("catalog").catch(templates.retry);
          const updated = await onSaved();
          showToast(templateAction === "copy" ? "已另存为模板" : "已更新来源模板");
          if (!updated && templateAction === "copy") onClose();
        })}>
        {templateAction === "copy" ? "使用此指令已保存的内容新建模板，并关联到此指令。"
          : "用此指令已保存的内容更新来源模板。其他会话可自行应用更新。"}
      </ConfirmAction>}
    </ActionDialog>}
  </>);
}
