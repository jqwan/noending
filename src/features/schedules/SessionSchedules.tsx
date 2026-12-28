import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "../../api";
import type { ScheduleDefinition, SessionSchedule } from "../../types";
import { ActionDialog, ReadFailure } from "../../components/ActionDialog";
import { DetailContent, DetailList, DetailListRow, DetailLoading, DetailSection } from "../../components/DetailSection";
import { showToast } from "../../components/Toast";
import Icon from "../../components/Icon";
import { useResourceRead } from "../../hooks/useResourceRead";
import TemplatePicker from "../TemplatePicker";
import { useTerminalResumeStates } from "../sessions/useTerminalResumeStates";
import { ConfirmAction, frequencyLabel, IconAction, ScheduleForm, ScheduleTiming } from "./ScheduleForm";
import { scheduleTemplates, sessionSchedules } from "./resources";

type Edit =
  | { mode: "pick" }
  | { mode: "edit"; task?: SessionSchedule; draft?: ScheduleDefinition }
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
      <ScheduleTemplatePicker onClose={() => setEdit(null)} onFill={draft => setEdit({ mode: "edit", draft })} />
    )}
    {edit?.mode === "edit" && (
      <ScheduleEditor
        key={edit.task?.id ?? "new"}
        sessionId={sessionId}
        task={tasks.value?.find(task => task.id === edit.task?.id) ?? edit.task}
        draft={edit.draft}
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

function ScheduleTemplatePicker({ onClose, onFill }: {
  onClose: () => void;
  onFill: (draft: ScheduleDefinition) => void;
}) {
  const { value, error, retry } = useResourceRead(scheduleTemplates, "catalog");
  return <TemplatePicker label="指令模板" icon="clock" error={error} retry={retry}
    rows={value?.map(({ id, definition }) => ({
      id, name: definition.name, content: definition.description,
      summary: frequencyLabel(definition.frequency), draft: definition,
    }))}
    preview={definition => <DetailContent label="模板提示词内容">
      {definition.frequency?.kind === "custom" && <p className="detail-description muted small">
        {new Date(definition.frequency.start * 1000).toLocaleString()} · {definition.frequency.rule}
      </p>}
      <p className="detail-description">{definition.description}</p>
    </DetailContent>}
    onClose={onClose} onFill={onFill} />;
}

export function ScheduleEditor({ sessionId, task, draft, onClose, onSaved }: {
  sessionId: string;
  task?: SessionSchedule;
  draft?: ScheduleDefinition;
  onClose: () => void;
  onSaved: () => void;
}) {
  const [copy, setCopy] = useState<ScheduleDefinition | null>(null);
  return <>
    <ActionDialog title={task ? "编辑指令" : draft?.task_id ? "安排任务跟进" : draft ? "添加指令" : "新建指令"} onClose={onClose}>
      {({ busy, onCancel, run }) => <ScheduleForm
        initial={task?.definition ?? draft}
        saveLabel={draft?.task_id ? "安排跟进" : draft ? "添加到会话" : "保存"}
        activeSchedule={!task || task.next_at !== null || task.definition.frequency == null}
        busy={busy}
        onCancel={onCancel}
        onSaveAsTemplate={task ? setCopy : undefined}
        onSave={definition => run(async () => {
          await api.saveSessionSchedule(sessionId, task?.id ?? null, definition);
          onSaved();
        })}
      />}
    </ActionDialog>
    {copy && <ActionDialog title="另存为模板" onClose={() => setCopy(null)}>
      {({ busy, onCancel, run }) => <ScheduleForm initial={copy} busy={busy} onCancel={onCancel}
        saveLabel="保存模板" onSave={definition => run(async () => {
          const id = await api.saveScheduleTemplate(null, definition);
          const catalog = scheduleTemplates.get("catalog");
          if (catalog) scheduleTemplates.set("catalog", [{ id, definition }, ...catalog]);
          void scheduleTemplates.refresh("catalog").catch(() => {});
          showToast("已另存为模板");
        })} />}
    </ActionDialog>}
  </>;
}
