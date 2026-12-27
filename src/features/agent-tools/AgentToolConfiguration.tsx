import { DetailLayout } from "../../components/DetailLayout";
import { Field } from "../../components/common";
import { DetailFields, DetailList, DetailListRow, DetailLoading, DetailSection } from "../../components/DetailSection";
import Notice from "../../components/Notice";
import { useEffect, useState } from "react";
import { api } from "../../api";
import { onEvent, EVT_SYNCED, EVT_TERMINALS, EVT_TERMINAL_ACTIVITY, type Route } from "../../app/routes";
import Icon from "../../components/Icon";
import type { AgentTool, AgentToolStatusEntry } from "../../types";
import { AGENT_TOOL_LABELS } from "../../types";
import GuideSection from "../agents/GuideSection";
import SessionMiniList from "../sessions/SessionMiniList";
import { CatalogStatus } from "./RuntimeFields";
import { readRuntimeCatalog } from "./runtimeCatalog";
import { useAgentRuntime } from "./useAgentRuntime";
import { removedTargets } from "../../app/removedTargets";
import { ReadFailure } from "../../components/ActionDialog";
import { toolSessions } from "./agentToolsCache";
import { extractVersion } from "./AgentToolsView";

export default function AgentToolConfiguration({
  agent,
  entry,
  reload,
  navigate,
  packagesSection,
  sourcesSection,
}: {
  agent: AgentTool;
  entry?: AgentToolStatusEntry;
  reload: () => Promise<void>;
  navigate: (route: Route) => void;
  packagesSection?: React.ReactNode;
  sourcesSection?: React.ReactNode;
}) {
  const [revision, setRevision] = useState(0);
  const runtime = useAgentRuntime(agent, Boolean(entry?.terminal_cli), revision);
  const block = runtime.settings?.dispatch_block;
  useEffect(() => {
    if (!entry?.terminal_cli) return;
    const refresh = () => setRevision(n => n + 1);
    return onEvent(EVT_TERMINAL_ACTIVITY, refresh);
  }, [entry?.terminal_cli]);
  useEffect(() => {
    if (!block) return;
    const timer = window.setInterval(() => setRevision(n => n + 1), 30_000);
    return () => window.clearInterval(timer);
  }, [block]);
  const options = runtime.options ?? readRuntimeCatalog(agent)?.value;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const sessions = toolSessions.useValue(agent)?.filter(session => !removedTargets.sessions.has(session.id));
  const [listError, setListError] = useState("");
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    let revision = 0;
    const load = () => {
      const request = ++revision;
      void toolSessions.refresh(agent).then(
        () => { if (request === revision) setListError(""); },
        reason => { if (request === revision) setListError(String(reason)); },
      );
    };
    load();
    const offSync = onEvent(EVT_SYNCED, load);
    const offTerm = onEvent(EVT_TERMINALS, load);
    return () => {
      revision++;
      offSync();
      offTerm();
    };
  }, [agent, attempt]);

  const action = async (fn: () => Promise<unknown>) => {
    setBusy(true);
    setError("");
    try {
      await fn();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="agent-detail-wrapper">
      {(error || runtime.error) && (
        <Notice role="alert"  >
          {error || runtime.error}
        </Notice>
      )}

      <DetailLayout panel={<><DetailSection sectionId="installation" label="安装与启动" title={<>
              <Icon name="settings" />
              <span>安装与启动</span>
            </>}>

            <DetailFields>
              {entry?.terminal_cli ? <>
                <Field label="CLI" action={<button
                  className="btn ghost icon-button small" disabled={busy}
                  title="重新检测 CLI" aria-label="重新检测"
                  onClick={() => void action(async () => {
                    runtime.setLoaded(await api.redetectTool(agent));
                    runtime.invalidate();
                    await reload();
                  })}
                ><Icon name="refresh" className={busy ? "spinning" : ""} /></button>}>
                  {entry.detected ? "CLI 已检测到" : "未检测到 CLI"}
                  {entry.version ? ` · ${extractVersion(entry.version) ? `v${extractVersion(entry.version)}` : entry.version}` : ""}
                </Field>
                {entry.executable && <Field label="可执行文件路径" copyValue={entry.executable}>
                  <span className="mono" title={entry.executable}>{entry.executable}</span>
                </Field>}
              </> : <Field label="CLI"><span className="muted">该 运行工具 不支持新建终端会话，可同步历史会话。</span></Field>}
              {entry?.desktop_app && <Field label="桌面应用">
                {entry.desktop_app} · {entry.desktop_app_present ? "已检测到桌面应用" : "未检测到桌面应用"}
              </Field>}
            </DetailFields>
          </DetailSection></>}>
          {sourcesSection}
          {entry?.terminal_cli && (
            <DetailSection sectionId="models" label="模型与思考等级" title={<>
                  <Icon name="sliders" />
                  <span>模型与思考等级</span>
                </>} actions={<>
                  <button
                    className="btn ghost icon-button small"
                    disabled={runtime.loading || !runtime.settings}
                    onClick={() => void runtime.refresh(true)}
                    title="刷新模型列表"
                    aria-label="刷新模型列表"
                  >
                    <Icon name="refresh" className={runtime.loading ? "spinning" : ""} />
                  </button>
                </>}>

              <p className="muted small" style={{ marginTop: 0 }}>
                展示当前 AgentTool 支持的模型与思考强度。新建会话时可在发送前直接选择。
              </p>
              {block && <Notice tone="warning">
                当前配置暂停自动派工 · {block}
              </Notice>}
              <div className="agent-model-content">
                {options && <CatalogStatus options={options} />}
                {options && (
                  <div className="agent-facts-group">
                    {options.models.length > 0 ? (
                      (() => {
                        const hasPerModelEfforts = options.models.some((x) => x.supported_efforts.length > 0);
                        return (
                          <DetailList label="模型列表">
                            {options.models.map((m) => {
                              const efforts = hasPerModelEfforts
                                ? m.supported_efforts
                                : options.effort_levels;
                              return (
                                <DetailListRow key={`${m.provider || ""}/${m.id}`}
                                  title={m.display_name ?? m.id}
                                  meta={m.provider && <span className="badge">{m.provider}</span>}
                                  description={<>思考档位：{efforts.length > 0 ? efforts.join(" / ") : (hasPerModelEfforts ? "不支持" : "由 运行工具 自行决定")}</>}
                                />
                              );
                            })}
                          </DetailList>
                        );
                      })()
                    ) : (
                      <p className="muted small" style={{ margin: 0 }}>
                        暂未发现模型，点击右上角刷新按钮从 CLI 获取。
                      </p>
                    )}
                  </div>
                )}
              </div>
            </DetailSection>
          )}
          <DetailSection sectionId="sessions" label="会话" title={<>
                <Icon name="chat" />
                <span>会话{sessions && `（${sessions.length}）`}</span>
              </>} actions={<>{Boolean(entry?.terminal_cli && entry?.detected) && (
                <button
                  className="btn ghost icon-button small"
                  title={`使用 ${AGENT_TOOL_LABELS[agent]} 新建会话`}
                  aria-label="新建会话"
                  onClick={() => navigate({ view: "new-session", agent })}
                >
                  <Icon name="plus" />
                </button>
              )}</>}>


            {listError && <ReadFailure message={listError} retry={() => setAttempt(value => value + 1)} />}
            {!sessions && !listError && <DetailLoading>正在读取会话…</DetailLoading>}
            {sessions && <SessionMiniList
              sessions={sessions}
              emptyText="该 运行工具 下还没有会话。"
              navigate={navigate}
            />}
          </DetailSection>
          <GuideSection key={agent} scope={{ kind: "tool", tool: agent }} />
          {packagesSection}
      </DetailLayout>
    </div>
  );
}
