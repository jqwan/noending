import { useEffect, useState } from "react";
import CustomSelect, { type CustomSelectProps } from "../../components/CustomSelect";
import { sessionDisplayTitle } from "../sessions/sessionDisplay";
import { extractionProjectsResource, extractionSessionsResource } from "./settingsResources";
import type { ExtractionSettings } from "../../types";

type Selection = NonNullable<ExtractionSettings["session"]>;

export default function ExtractionSessionPicker({ selection, disabled, onChange }: {
  selection: Selection | null;
  disabled: boolean;
  onChange: (selection: Selection | null) => Promise<boolean>;
}) {
  const [browsedProject, setBrowsedProject] = useState<string | null>(null);
  const [projectsError, setProjectsError] = useState(false);
  const [failedSessionProject, setFailedSessionProject] = useState("");
  const [projectsAttempt, setProjectsAttempt] = useState(0);
  const [sessionsAttempt, setSessionsAttempt] = useState(0);
  const projectId = browsedProject ?? selection?.project_id ?? "";
  const sessionId = selection?.project_id === projectId ? selection.session_id : "";
  const projects = extractionProjectsResource.useValue("projects");
  const sessions = extractionSessionsResource.useValue(projectId);
  const projectAvailable = projects?.some(project => project.id === projectId && project.visibility === "normal") ?? false;
  const sessionsError = !!projectId && failedSessionProject === projectId;

  useEffect(() => {
    let active = true;
    setProjectsError(false);
    extractionProjectsResource.revalidate("projects").catch(() => {
      if (active) setProjectsError(true);
    });
    return () => { active = false; };
  }, [projectsAttempt]);

  useEffect(() => {
    if (!projectAvailable) return;
    let active = true;
    setFailedSessionProject("");
    extractionSessionsResource.revalidate(projectId).catch(() => {
      if (active) setFailedSessionProject(projectId);
    });
    return () => { active = false; };
  }, [projectAvailable, projectId, sessionsAttempt]);

  const projectOptions: CustomSelectProps["options"] = [
    { value: "", label: "独立后台提取" },
    ...(projects ?? []).filter(project => project.visibility === "normal").map(project => ({
      value: project.id,
      label: `${project.is_agent ? "智能体" : "项目"} · ${project.name}`,
      icon: project.is_agent ? "spark" : "folder",
    })),
  ];
  if (projectId && !projectAvailable) {
    projectOptions.push({
      value: projectId,
      label: projects ? "所选项目或智能体不可用" : "正在读取项目与智能体…",
      disabled: true,
    });
  }

  const sessionOptions: CustomSelectProps["options"] = (sessions ?? []).map(session => {
    const title = sessionDisplayTitle(session.title);
    const duplicate = sessions?.some(other => other.id !== session.id && sessionDisplayTitle(other.title) === title);
    return { value: session.id, label: duplicate ? `${title} · ${session.id.slice(0, 8)}` : title };
  });
  if (sessionId && !sessionOptions.some(option => option.value === sessionId)) {
    sessionOptions.push({
      value: sessionId,
      label: sessions || !projectAvailable ? "所选会话不可用" : "正在读取会话…",
      disabled: true,
    });
  }

  return (
    <>
      <div className="extraction-controls-row">
        <div className="extraction-control-group">
          <span className="extraction-control-label">项目或智能体</span>
          <CustomSelect
            ariaLabel="项目或智能体"
            className="extraction-select"
            value={projectId}
            options={projectOptions}
            disabled={disabled || (!projects && !projectsError)}
            onChange={async id => {
              if (id) {
                setBrowsedProject(id === selection?.project_id ? null : id);
              } else if (!selection || await onChange(null)) {
                setBrowsedProject(null);
              }
            }}
          />
        </div>
        {projectId && (
          <div className="extraction-control-group">
            <span className="extraction-control-label">提取会话</span>
            <CustomSelect
              ariaLabel="提取会话"
              className="extraction-select"
              value={sessionId}
              placeholder={!projectAvailable ? "暂无可用会话" : !sessions ? "正在读取会话…" : sessions.length ? "选择会话" : "暂无 Codex 会话"}
              options={sessionOptions}
              disabled={disabled || !projectAvailable || !sessions?.length}
              onChange={async id => {
                if (id !== sessionId && await onChange({ project_id: projectId, session_id: id })) {
                  setBrowsedProject(null);
                }
              }}
            />
          </div>
        )}
      </div>
      {projectsError && (
        <div role="alert" className="danger small">
          读取项目与智能体失败。<button className="btn small" onClick={() => setProjectsAttempt(attempt => attempt + 1)}>重试</button>
        </div>
      )}
      {sessionsError && (
        <div role="alert" className="danger small">
          读取会话失败。<button className="btn small" onClick={() => setSessionsAttempt(attempt => attempt + 1)}>重试</button>
        </div>
      )}
      {projectId && (
        <p className="muted small" style={{ margin: 0 }}>
          {selection && !sessionId
            ? "选定新会话后才会替换当前提取会话。"
            : "目前支持 Codex 会话。提取会临时继承所选会话的历史，运行配置来自 Codex 的运行工具设置。"}
        </p>
      )}
    </>
  );
}
