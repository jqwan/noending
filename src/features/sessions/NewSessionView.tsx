import "../../components/pickerControl.css";
import PopupMenu, { PopupMenuItem } from "../../components/PopupMenu";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import "./newSession.css";
import { api } from "../../api";

import { startupToolDetection, toolStatusResource } from "../agent-tools/agentToolsCache";
import { useAgentRuntime } from "../agent-tools/useAgentRuntime";
import RuntimePopover from "./RuntimePopover";
import { readNewSessionPreferences, updateNewSessionPreferences, lastNewSessionRuntime, rememberNewSessionRuntime } from "./newSessionPreferences";
import AgentToolIcon from "../../components/AgentToolIcon";
import Icon from "../../components/Icon";
import BrandLockup from "../../components/BrandLockup";
import { showToast } from "../../components/Toast";
import type { Route } from "../../app/routes";
import { announceLaunch } from "../launcher/LaunchResultModal";
import { useLaunchPreview } from "../launcher/useLaunchPreview";
import { ellipsisPathMiddle } from "./ellipsisPathMiddle";
import {
  AGENT_TOOL_LABELS,
  type AgentTool,
  type AgentRuntimeOverrides,
  type ProjectCardData,
} from "../../types";
import { isSelectableProject } from "../projects/projectKind";
import PageHeader from "../../layout/PageHeader";

/** 新会话页：预览启动目录，打开终端时可携带首条消息。 */
export type NewSessionViewProps = {
  /** 单次指定 运行工具，不修改全局默认设置。 */
  agent?: AgentTool | null;
  /** 预置选中的项目 ID；省略时恢复手动选择，首次使用选择默认工作目录所属项目。 */
  projectId?: string | null;
  archivePathId?: string;
  navigate: (r: Route) => void;
};

// Match the launcher's UTF-16 limit (String.length); keep long drafts intact.
const INLINE_MESSAGE_LIMIT = 2000;

/** 支持终端 CLI 启动的 运行工具 集合（Qoder、WorkBuddy、DSH、ZCode 等纯桌面/无 CLI 运行工具 不在此列） */
const CLI_AGENTS: AgentTool[] = ["codex", "claude_code", "pi", "antigravity"];

export default function NewSessionView({
  agent: initialTool,
  projectId: initialProjectId,
  archivePathId,
  navigate,
}: NewSessionViewProps) {
  const allowedAgents = CLI_AGENTS;
  const [savedPreferences] = useState(readNewSessionPreferences);
  const [defaultTool, setDefaultTool] = useState<AgentTool | null>(null);
  const [projects, setProjects] = useState<ProjectCardData[]>([]);
  const [selectedProjectId, setSelectedProjectId] = useState<string>(
    initialProjectId && initialProjectId !== "none" ? initialProjectId : ""
  );
  /** 这个项目是从默认工作目录推出来的，不是用户挑的。标签要认这层"默认"，
   *  否则用户会以为自己选过它。 */
  const [projectDefaulted, setProjectDefaulted] = useState(false);
  const toolStatus = toolStatusResource.useValue("agent-tools");
  const detectionFinished = startupToolDetection.useValue("startup");
  const [selectedTool, setSelectedTool] = useState<AgentTool>(() => {
    if (initialTool && allowedAgents.includes(initialTool)) {
      return initialTool;
    }
    return savedPreferences.agent && allowedAgents.includes(savedPreferences.agent) ? savedPreferences.agent : "codex";
  });
  const [runtimeChoice, setRuntimeChoice] = useState(() => ({ agent: selectedTool, value: lastNewSessionRuntime(selectedTool) }));
  const runtimeOverride = useMemo(() => runtimeChoice.agent === selectedTool ? runtimeChoice.value
    : lastNewSessionRuntime(selectedTool), [runtimeChoice, selectedTool]);
  const setRuntimeOverride = (value: AgentRuntimeOverrides) => setRuntimeChoice({ agent: selectedTool, value });
  const runtime = useAgentRuntime(selectedTool, true);
  const [message, setMessage] = useState("");
  const [busy, setBusy] = useState(false);
  const [projectMenuOpen, setProjectMenuOpen] = useState(false);
  const [dirMenuOpen, setDirMenuOpen] = useState(false);
  const [agentMenuOpen, setAgentMenuOpen] = useState(false);
  const projectRef = useRef<HTMLDivElement>(null);
  const dirRef = useRef<HTMLDivElement>(null);
  const agentRef = useRef<HTMLDivElement>(null);
  const mounted = useRef(true);
  const launching = useRef(false);
  const agentChanged = useRef(false);
  const projectChanged = useRef(false);
  const messageChanged = useRef(false);
  const [projectError, setProjectError] = useState("");
  const [projectLoadAttempt, setProjectLoadAttempt] = useState(0);
  const [archiveDirectory, setArchiveDirectory] = useState<string>();

  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);

  useEffect(() => {
    if (!projectMenuOpen && !dirMenuOpen && !agentMenuOpen) return;
    const handleClickOutside = (e: MouseEvent) => {
      if (projectMenuOpen && !projectRef.current?.contains(e.target as Node)) {
        setProjectMenuOpen(false);
      }
      if (dirMenuOpen && !dirRef.current?.contains(e.target as Node)) {
        setDirMenuOpen(false);
      }
      if (agentMenuOpen && !agentRef.current?.contains(e.target as Node)) {
        setAgentMenuOpen(false);
      }
    };
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setProjectMenuOpen(false);
        setDirMenuOpen(false);
        setAgentMenuOpen(false);
      }
    };
    window.addEventListener("mousedown", handleClickOutside);
    window.addEventListener("keydown", handleKeyDown);
    return () => {
      window.removeEventListener("mousedown", handleClickOutside);
      window.removeEventListener("keydown", handleKeyDown);
    };
  }, [projectMenuOpen, dirMenuOpen, agentMenuOpen]);

  useEffect(() => {
    let cancelled = false;
    setProjectError("");
    if (archivePathId) setArchiveDirectory(undefined);
    void Promise.all([
      api.listProjectCards(),
      archivePathId ? Promise.resolve(null) : api.getWorkspaceSettings(),
      archivePathId && initialProjectId ? api.getProjectDetail(initialProjectId) : Promise.resolve(null),
    ])
      .then(async ([cards, settings, archiveProject]) => {
        if (cancelled) return;
        cards = cards.filter(p => p.visibility !== "archived");
        const preferences = readNewSessionPreferences();
        const entryProject = cards.find(p => p.id === initialProjectId && isSelectableProject(p));
        let projectId = entryProject?.id ?? "";
        let defaultDir = "";
        if (archivePathId) {
          const path = archiveProject?.workspace_paths.find(path => path.id === archivePathId && path.exists);
          if (!entryProject || archiveProject?.project.visibility !== "normal"
            || archiveProject.agent?.workspace_path_id !== archivePathId || !path) {
            throw new Error("智能体档案目录不可用，请先在详情页修复");
          }
          setArchiveDirectory(path.canonical_path);
        }
        if (!projectId && !archivePathId && initialProjectId !== "none"
          && cards.some(p => p.id === preferences.projectId && isSelectableProject(p))) {
          projectId = preferences.projectId;
        }
        if (!projectId && settings) {
          defaultDir = settings.default_workspace;
          // 使用目录身份而非名称；聊天项目可以改名或转为 Git 项目。
          projectId = cards.find((p) => [...p.search_paths, ...p.representative_paths].includes(defaultDir))?.id ?? "";
          if (!projectId) {
            // 首次使用时默认目录可能尚未注册，由现有目录注册流程派生项目。
            const result = await api.addProjectPath(defaultDir);
            if (cancelled) return;
            projectId = result.project_id;
            defaultDir = result.path.canonical_path;
            cards = (await api.listProjectCards()).filter(p => p.visibility !== "archived");
          }
          // 走到这里说明既没入口预置、也没记住上次选择：项目是默认工作目录推出来的。
          if (projectId) setProjectDefaulted(true);
        }
        if (cancelled) return;
        setProjects(cards);
        if (initialTool && allowedAgents.includes(initialTool) && !agentChanged.current) {
          updateNewSessionPreferences(current => ({ ...current, agent: initialTool }));
        }
        if (!projectChanged.current) {
          setSelectedProjectId(projectId);
          updateNewSessionPreferences(current => ({
            ...current,
            projectId: entryProject && !archivePathId ? projectId : current.projectId,
          }));
          const project = cards.find(p => p.id === projectId);
          const directories = project?.search_paths.length ? project.search_paths : (project?.representative_paths ?? []);
          const rememberedDir = preferences.directories[projectId];
          setSelectedDirPath(directories.includes(rememberedDir) ? rememberedDir
            : directories.includes(defaultDir) ? defaultDir : (directories[0] ?? ""));
          if (!messageChanged.current) setMessage(preferences.drafts[projectId] ?? preferences.drafts[""] ?? "");
          // Text typed before the project query completed belongs to the resolved project.
          if (preferences.drafts[""] !== undefined) {
            updateNewSessionPreferences(current => {
              const drafts = { ...current.drafts };
              drafts[projectId] = messageChanged.current ? drafts[""] : (drafts[projectId] ?? drafts[""]);
              delete drafts[""];
              return { ...current, drafts };
            });
          }
        }
      })
      .catch((reason) => {
        if (!cancelled) setProjectError(`读取项目失败：${String(reason)}`);
      });

    return () => { cancelled = true; };
  }, [initialTool, initialProjectId, archivePathId, projectLoadAttempt]);

  useEffect(() => {
    void toolStatusResource.revalidate("agent-tools").catch(console.error);
    void startupToolDetection.ensure("startup");
  }, []);

  useEffect(() => {
    let cancelled = false;
    if (!initialTool) {
      api
        .getDefaultTool()
        .then((def) => {
          if (!cancelled && def && allowedAgents.includes(def)) {
            setDefaultTool(def);
            if (!agentChanged.current && (!savedPreferences.agent || !allowedAgents.includes(savedPreferences.agent))) {
              setSelectedTool(def);
            }
          }
        })
        .catch(console.error);
    }
    return () => { cancelled = true; };
  }, [initialTool, detectionFinished]);

  const cliAgents = toolStatus
    ? (Object.keys(AGENT_TOOL_LABELS) as AgentTool[]).filter(
        (a) => allowedAgents.includes(a) && toolStatus[a]?.terminal_cli && toolStatus[a]?.detected && toolStatus[a]?.launch_enabled
      )
    : allowedAgents;

  const agentAvailable = Boolean(toolStatus && cliAgents.includes(selectedTool));
  // 「一个都没探到」和「这个被关了」是两种处境，下一步也不同：前者要去装，后者要去开。
  const anyAgentDetected = Boolean(toolStatus
    && allowedAgents.some(a => toolStatus[a]?.terminal_cli && toolStatus[a]?.detected));
  useEffect(() => {
    if (!toolStatus || !cliAgents.length || (agentChanged.current && agentAvailable)) return;
    const preferred = [initialTool, savedPreferences.agent, defaultTool, cliAgents[0]]
      .find((candidate): candidate is AgentTool => Boolean(candidate && cliAgents.includes(candidate)));
    if (preferred && preferred !== selectedTool) {
      setSelectedTool(preferred);
      setRuntimeChoice({ agent: preferred, value: lastNewSessionRuntime(preferred) });
    }
  }, [toolStatus, agentAvailable, selectedTool, initialTool, savedPreferences.agent, defaultTool, cliAgents.join(",")]);

  const selectedProject = projects.find((p) => p.id === selectedProjectId) ?? null;

  const selectableProjects = useMemo(() => {
    return projects
      .filter((p) => p.id === selectedProjectId || isSelectableProject(p))
      .sort((a, b) => {
        const aTime = a.last_activity_at || a.updated_at || a.created_at || "";
        const bTime = b.last_activity_at || b.updated_at || b.created_at || "";
        const cmp = bTime.localeCompare(aTime);
        return cmp !== 0 ? cmp : a.name.localeCompare(b.name);
      });
  }, [projects, selectedProjectId]);

  const [projectDetailPaths, setProjectDetailPaths] = useState<Record<string, { canonical_path: string; exists: boolean }[]>>({});

  useEffect(() => {
    if (archivePathId || !selectedProjectId || !api.getProjectDetail) return;
    let cancelled = false;
    api
      .getProjectDetail(selectedProjectId)
      .then((detail) => {
        if (!cancelled && detail?.workspace_paths) {
          setProjectDetailPaths((prev) => ({
            ...prev,
            [selectedProjectId]: detail.workspace_paths.map((wp) => ({
              canonical_path: wp.canonical_path,
              exists: wp.exists,
            })),
          }));
        }
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [archivePathId, selectedProjectId]);

  const projectDirs: string[] = useMemo(() => {
    if (!selectedProject) return [];
    const rawDirs = selectedProject.search_paths?.length
      ? selectedProject.search_paths
      : selectedProject.representative_paths;
    const detailPaths = projectDetailPaths[selectedProject.id];
    if (detailPaths && detailPaths.length > 0) {
      const nonMissing = new Set(
        detailPaths.filter((wp) => wp.exists).map((wp) => wp.canonical_path)
      );
      const filtered = rawDirs.filter((d) => nonMissing.has(d));
      if (filtered.length > 0) return filtered;
    }
    return rawDirs;
  }, [selectedProject, projectDetailPaths]);

  const [selectedDirPath, setSelectedDirPath] = useState<string>("");
  const [dirGitStates, setDirGitStates] = useState<Record<string, boolean>>({});

  useEffect(() => {
    if (projectDirs.length > 0 && !projectDirs.includes(selectedDirPath)) {
      setSelectedDirPath(projectDirs[0]);
    }
  }, [projectDirs, selectedDirPath]);

  const projectDirectory = projectDirs.includes(selectedDirPath) ? selectedDirPath : projectDirs[0];
  const probeTarget = archivePathId ? undefined : projectDirectory;
  useEffect(() => {
    const target = probeTarget;
    if (!target || selectedProject?.kind === "git" || dirGitStates[target] !== undefined) return;
    if (!api.probeWorkspacePath) return;
    let cancelled = false;
    api
      .probeWorkspacePath(target)
      .then((probe) => {
        if (!cancelled && probe) {
          setDirGitStates((prev) => ({
            ...prev,
            [target]: probe.git_state === "detected",
          }));
        }
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [probeTarget, selectedProject?.kind, dirGitStates]);

  const launchCwd = archivePathId ? archiveDirectory : projectDirectory;
  const archiveReady = !archivePathId || Boolean(archiveDirectory);

  // 没有目录不是错误：后端 `resolve_new_cwd` 会回落到 NoEnding 默认工作目录
  // （`CwdSource::DefaultWorkspace`，不存在时还有 `Unresolved`），并且这个决定本来就
  // 要向用户说明。前端再拦一道就等于否定了标签里那句「默认工作目录」——所以这里不拦。
  const loadLaunchPreview = useCallback(async () => {
    if (!selectedTool || !agentAvailable || !archiveReady) return null;
    return api.previewNewSession(selectedTool, launchCwd, runtimeOverride);
  }, [selectedTool, launchCwd, runtimeOverride, agentAvailable, archiveReady]);

  const { preview, preparing, error, setError, refresh, clear: clearPreview } =
    useLaunchPreview(loadLaunchPreview);

  const handleProjectChange = (next: string) => {
    if (next === selectedProjectId) return;
    projectChanged.current = true;
    setProjectError("");
    clearPreview();
    setSelectedProjectId(next);
    // 用户亲手挑过之后，项目就不再是"默认"的了。
    setProjectDefaulted(false);
    const preferences = readNewSessionPreferences();
    setSelectedDirPath(preferences.directories[next] ?? "");
    setMessage(preferences.drafts[next] ?? "");
    messageChanged.current = false;
    updateNewSessionPreferences(current => ({ ...current, projectId: next }));
  };

  const handleDirChange = (next: string) => {
    if (next === selectedDirPath) return;
    clearPreview();
    setSelectedDirPath(next);
    updateNewSessionPreferences(current => ({ ...current, directories: { ...current.directories, [selectedProjectId]: next } }));
  };

  const handleAddNewProject = async () => {
    try {
      const picked = await open({
        directory: true,
        multiple: false,
        title: "选择项目目录",
      });
      if (!picked) return;
      const pickedPath = Array.isArray(picked) ? picked[0] : picked;
      if (!pickedPath) return;

      const res = await api.addProjectPath(pickedPath);
      const fresh = await api.listProjectCards();
      setProjects(fresh.filter(p => p.visibility !== "archived"));
      if (res.project_id) {
        handleProjectChange(res.project_id);
        const directory = res.path.canonical_path || pickedPath;
        setSelectedDirPath(directory);
        updateNewSessionPreferences(current => ({ ...current, directories: { ...current.directories, [res.project_id!]: directory } }));
      }
      showToast(`已添加到项目「${res.project_name}」`);
    } catch (e) {
      console.error(e);
      showToast(`添加项目失败：${String(e)}`);
    }
  };


  const handleAgentChange = (next: AgentTool) => {
    agentChanged.current = true;
    updateNewSessionPreferences(current => ({ ...current, agent: next }));
    if (next === selectedTool) return;
    clearPreview();
    setRuntimeChoice({ agent: next, value: lastNewSessionRuntime(next) });
    setSelectedTool(next);
  };

  const handleMessageChange = (next: string) => {
    messageChanged.current = true;
    setMessage(next);
    updateNewSessionPreferences(current => {
      const drafts = { ...current.drafts };
      if (next) drafts[selectedProjectId] = next;
      else delete drafts[selectedProjectId];
      return { ...current, drafts };
    });
  };

  const hasMessage = Boolean(message.trim());
  const messageUsesFile = message.length > INLINE_MESSAGE_LIMIT;
  const launchLabel = hasMessage ? "发送" : "打开终端";
  const canSend = Boolean(selectedTool && agentAvailable && archiveReady && preview && !preparing && !busy);

  /** 这一发落在哪个目录，必须说出来。后端 `CwdResolution` 分四档并备好 note，
   *  但对 New 流程而言 `default_workspace` 那档 `fallback` 是 false、`note` 是空——
   *  用户没挑目录时，前端得替它把那句话补上，否则会话开在哪儿无人知晓。 */
  const cwdNote = (() => {
    const resolution = preview;
    if (!resolution) return "";
    // 后端约定：只要发生了 fallback 就必须可见，不接受沉默降级。
    if (resolution.fallback) return resolution.note ?? "未从默认工作目录启动";
    if (launchCwd) return resolution.source === "explicit" ? resolution.note ?? "" : "";
    if (resolution.note) return resolution.note;
    return resolution.source === "default_workspace" && resolution.cwd
      ? `未选择项目目录，将从默认工作目录启动：${resolution.cwd}`
      : "";
  })();

  const start = async () => {
    if (!canSend || launching.current) return;
    launching.current = true;
    agentChanged.current = true;
    clearPreview();
    setBusy(true);
    setError("");
    try {
      const r = await api.launchEmbeddedNew(selectedTool, launchCwd, hasMessage ? message : undefined, runtimeOverride);
      announceLaunch("启动", r);
      if (r.terminal_id) {
        updateNewSessionPreferences(current => {
          const drafts = { ...current.drafts };
          // Do not erase a newer draft written while this launch was in flight.
          if (drafts[selectedProjectId] === message) delete drafts[selectedProjectId];
          return { ...current, drafts };
        });
        if (mounted.current) setMessage("");
        navigate({ view: "terminal", terminalId: r.terminal_id });
      } else {
        throw new Error("未返回新会话终端");
      }
    } catch (e: unknown) {
      if (!mounted.current) return;
      launching.current = false;
      setBusy(false);
      // launchEmbeddedNew 会重新 prepare；失败后恢复预览以便重试。
      await refresh();
      setError(`启动失败：${String(e)}`);
    }
  };


  // 没选项目时后端用默认工作目录推出一个，标签必须认这层"默认"：写「选择项目」会
  // 让人以为还得自己定，直接写项目名又像是自己挑的。名字取自项目卡片，不写死。
  const projectLabel = !selectedProject ? "选择项目"
    : projectDefaulted ? `默认 · ${selectedProject.name}`
    : selectedProject.name;

  const currentDir = launchCwd || "";
  const dirLabel = currentDir ? ellipsisPathMiddle(currentDir, 28) : "默认工作目录";

  const agentLabel = AGENT_TOOL_LABELS[selectedTool] ?? selectedTool;

  return (
    <main className="main new-session-page" aria-labelledby="new-session-title">
      <PageHeader title={archivePathId ? "开始对话" : "新建会话"} icon={<Icon name="chatPlus" />} />
      <div className="new-session-content">
        <div className="new-session-heading">
          <BrandLockup cap={13} />
          {/* 没选项目是合法起点（会话会落在默认工作目录），所以不能再拿「这里」填空——
              那读起来像指代不明。无项目时就直接问要做什么。 */}
          <h1 id="new-session-title">
            {selectedProject && archivePathId ? `你想和 ${selectedProject.name} 处理什么？`
              : selectedProject ? `你想在 ${selectedProject.name} 中构建什么？` : "你想构建什么？"}
          </h1>
        </div>

        <form className="new-session-form" onSubmit={(e) => { e.preventDefault(); void start(); }}>
          <div className="new-session-context">
            {archivePathId ? (
              <div className="picker-control new-session-dir" title={archiveDirectory}>
                <Icon name="folder" />
                <span className="picker-control-label truncate">
                  {archiveDirectory ? `档案目录 · ${dirLabel}` : "档案目录"}
                </span>
              </div>
            ) : <>
            <div
              className={`picker-control new-session-project has-custom-menu${projectMenuOpen ? " open" : ""}`}
              ref={projectRef}
              onClick={(e) => {
                if (busy) return;
                if ((e.target as HTMLElement).closest(".picker-menu")) return;
                setProjectMenuOpen((v) => !v);
                setDirMenuOpen(false);
                setAgentMenuOpen(false);
              }}
              onKeyDown={(e) => {
                if (busy) return;
                if (e.key === "Enter" || e.key === " " || e.key === "ArrowDown") {
                  if (!projectMenuOpen) {
                    e.preventDefault();
                    setProjectMenuOpen(true);
                    setDirMenuOpen(false);
                    setAgentMenuOpen(false);
                  }
                }
              }}
              tabIndex={busy ? -1 : 0}
              role="button"
              aria-haspopup="menu"
              aria-expanded={projectMenuOpen}
              aria-label={`所属项目：${projectLabel}`}
              title={projectLabel}
            >
              <Icon name="project" />
              <span className="picker-control-label truncate">{projectLabel}</span>
              <Icon name="chevronDown" className="picker-control-chevron" />
              <select
                aria-label="所属项目"
                title={projectLabel}
                value={selectedProjectId}
                onChange={(e) => {
                  if (e.target.value === "__new_project__") {
                    void handleAddNewProject();
                    return;
                  }
                  handleProjectChange(e.target.value);
                }}
                disabled={busy}
                tabIndex={-1}
              >
                {!selectedProject && <option value="" disabled>选择项目</option>}
                {selectableProjects.map((p) => (
                  <option key={p.id} value={p.id}>{p.name}</option>
                ))}
                <option value="__new_project__">+ 新增项目</option>
              </select>

              {projectMenuOpen && (
                <PopupMenu className="picker-menu" role="menu" aria-label="所属项目列表" onDismiss={() => setProjectMenuOpen(false)}>
                  <div className="picker-menu-list">
                    {selectableProjects.map((p) => {
                      const isSelected = selectedProjectId === p.id;
                      return (
                        <PopupMenuItem selected={isSelected}
                          key={p.id}
                          type="button"
                          className="picker-menu-item"
                          onClick={() => {
                            handleProjectChange(p.id);
                            setProjectMenuOpen(false);
                          }}
                          title={p.name}
                        >
                          <span className="menu-item-icon"><Icon name="project" /></span>
                          <span className="menu-item-label">{p.name}</span>

                        </PopupMenuItem>
                      );
                    })}
                  </div>
                  <div className="popup-menu-divider" />
                  <PopupMenuItem
                    type="button"
                    className="picker-menu-action"
                    onClick={() => {
                      void handleAddNewProject();
                      setProjectMenuOpen(false);
                    }}
                  >
                    <span className="action-icon"><Icon name="plus" /></span>
                    <span>新增项目</span>
                  </PopupMenuItem>
                </PopupMenu>
              )}
            </div>

            {(() => {
              const canSwitchDir = projectDirs.length > 1;
              return (
                <div
                  className={`picker-control new-session-dir${canSwitchDir ? " has-custom-menu" : ""}${dirMenuOpen && canSwitchDir ? " open" : ""}`}
                  ref={dirRef}
                  onClick={(e) => {
                    if (busy || !canSwitchDir) return;
                    if ((e.target as HTMLElement).closest(".picker-menu")) return;
                    setDirMenuOpen((v) => !v);
                    setProjectMenuOpen(false);
                    setAgentMenuOpen(false);
                  }}
                  onKeyDown={(e) => {
                    if (busy || !canSwitchDir) return;
                    if (e.key === "Enter" || e.key === " " || e.key === "ArrowDown") {
                      if (!dirMenuOpen) {
                        e.preventDefault();
                        setDirMenuOpen(true);
                        setProjectMenuOpen(false);
                        setAgentMenuOpen(false);
                      }
                    }
                  }}
                  tabIndex={busy || !canSwitchDir ? -1 : 0}
                  role={canSwitchDir ? "button" : undefined}
                  aria-haspopup={canSwitchDir ? "menu" : undefined}
                  aria-expanded={canSwitchDir ? dirMenuOpen : undefined}
                  aria-label={`项目目录：${currentDir || dirLabel}`}
                  title={currentDir || dirLabel}
                >
                  <Icon name="folder" />
                  <span className="picker-control-label truncate" title={currentDir || dirLabel}>
                    {dirLabel}
                  </span>
                  {canSwitchDir && <Icon name="chevronDown" className="picker-control-chevron" />}
                  <select
                    aria-label="项目目录"
                    title={currentDir || dirLabel}
                    value={selectedDirPath}
                    onChange={(e) => handleDirChange(e.target.value)}
                    disabled={busy || !canSwitchDir}
                    tabIndex={-1}
                  >
                    {projectDirs.map((dir) => (
                      <option key={dir} value={dir}>
                        {dir}
                      </option>
                    ))}
                  </select>

                  {dirMenuOpen && canSwitchDir && (
                    <PopupMenu className="picker-menu" role="menu" aria-label="项目目录列表" onDismiss={() => setDirMenuOpen(false)}>
                      <div className="picker-menu-list">
                        {projectDirs.map((dir) => {
                          const isSelected = (selectedDirPath || projectDirs[0]) === dir;
                          return (
                            <PopupMenuItem selected={isSelected}
                              key={dir}
                              type="button"
                              className="picker-menu-item"
                              onClick={() => {
                                handleDirChange(dir);
                                setDirMenuOpen(false);
                              }}
                              title={dir}
                            >
                              <span className="menu-item-icon">
                                <Icon name="folder" />
                              </span>
                              <span className="menu-item-label">{dir}</span>

                            </PopupMenuItem>
                          );
                        })}
                      </div>
                    </PopupMenu>
                  )}
                </div>
              );
            })()}
            </>}

          </div>

          <div className="new-session-composer" aria-busy={busy}>
            {/* 提示放进输入区内部而不是浮在上方：它解释的是「这条输入为什么发不出去」，
                离开输入框就成了另一条无关的横幅。 */}
            {!agentAvailable && (
              <p className="new-session-composer-notice">
                <span id="new-session-agent-notice">
                  {detectionFinished === undefined && !anyAgentDetected ? "正在检测可用的运行工具…"
                    : detectionFinished === false && !anyAgentDetected ? "读取运行工具检测结果失败，可前往设置重新检测。"
                    : anyAgentDetected
                    ? "当前运行工具无法开始新对话。可以换一个工具，或前往运行工具设置启用。"
                    : "还没有检测到可用于终端对话的运行工具。安装后即可开始。"}
                </span>
                <button
                  type="button"
                  className="new-session-notice-action"
                  onClick={() => navigate({ view: "agent-tools" })}
                >
                  前往运行工具设置
                </button>
              </p>
            )}
            <textarea
              autoFocus
              aria-label="首条消息"
              placeholder="描述你想完成的任务，或直接打开终端…"
              aria-describedby={agentAvailable
                ? "new-session-message-hint"
                : "new-session-agent-notice new-session-message-hint"}
              value={message}
              onChange={(e) => handleMessageChange(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing && e.keyCode !== 229) {
                  e.preventDefault();
                  void start();
                }
              }}
              disabled={busy}
              rows={2}
            />
            <div className="new-session-composer-footer">
              <div className="new-session-composer-footer-left">
                <div
                  className={`picker-control new-session-agent has-custom-menu${agentMenuOpen ? " open" : ""}`}
                  ref={agentRef}
                  onClick={(e) => {
                    if (busy) return;
                    if ((e.target as HTMLElement).closest(".picker-menu")) return;
                    setAgentMenuOpen((v) => !v);
                    setProjectMenuOpen(false);
                    setDirMenuOpen(false);
                  }}
                  onKeyDown={(e) => {
                    if (busy) return;
                    if (e.key === "Enter" || e.key === " " || e.key === "ArrowDown") {
                      if (!agentMenuOpen) {
                        e.preventDefault();
                        setAgentMenuOpen(true);
                        setProjectMenuOpen(false);
                        setDirMenuOpen(false);
                      }
                    }
                  }}
                  tabIndex={busy ? -1 : 0}
                  role="button"
                  aria-haspopup="menu"
                  aria-expanded={agentMenuOpen}
                  aria-label={`运行工具：${agentLabel}`}
                  title={agentLabel}
                >
                  <AgentToolIcon agent={selectedTool} size={16} />
                  <span className="picker-control-label">{agentLabel}</span>
                  <Icon name="chevronDown" className="picker-control-chevron" />
                  <select
                    aria-label="运行工具"
                    title={agentLabel}
                    value={selectedTool}
                    onChange={(e) => handleAgentChange(e.target.value as AgentTool)}
                    disabled={busy}
                    tabIndex={-1}
                  >
                    {cliAgents.map((a) => (
                      <option key={a} value={a}>
                        {AGENT_TOOL_LABELS[a]}
                        {toolStatus && !toolStatus[a]?.detected ? " (未检测到 TUI)" : ""}
                      </option>
                    ))}
                  </select>

                  {agentMenuOpen && (
                    <PopupMenu className="picker-menu dropup" role="menu" aria-label="运行工具列表" onDismiss={() => setAgentMenuOpen(false)}>
                      <div className="picker-menu-list">
                        {cliAgents.map((a) => {
                          const isSelected = a === selectedTool;
                          const notDetected = toolStatus && !toolStatus[a]?.detected;
                          return (
                            <PopupMenuItem selected={isSelected}
                              key={a}
                              type="button"
                              className="picker-menu-item"
                              onClick={() => {
                                handleAgentChange(a);
                                setAgentMenuOpen(false);
                              }}
                              title={AGENT_TOOL_LABELS[a]}
                            >
                              <span className="menu-item-icon">
                                <AgentToolIcon agent={a} size={16} />
                              </span>
                              <span className="menu-item-label">
                                {AGENT_TOOL_LABELS[a]}
                                {notDetected && <span className="menu-item-extra muted"> (未检测到 TUI)</span>}
                              </span>

                            </PopupMenuItem>
                          );
                        })}
                      </div>
                    </PopupMenu>
                  )}
                </div>
                <RuntimePopover
                  agent={selectedTool}
                  runtime={runtime}
                  value={runtimeOverride}
                  disabled={busy}
                  onChange={(v) => {
                    clearPreview();
                    setRuntimeOverride(v);
                    rememberNewSessionRuntime(selectedTool, v);
                  }}
                />
              </div>
              <div className="new-session-composer-footer-right">
                <button
                  type="submit"
                  className="new-session-send"
                  aria-label={busy ? "启动中…" : launchLabel}
                  title={busy ? "启动中…" : preparing ? "准备中…" : launchLabel}
                  disabled={!canSend}
                >
                  {busy ? <span className="new-session-spinner" aria-hidden="true" /> : (
                    <Icon name="arrowUp" />
                  )}
                </button>
              </div>
            </div>
          </div>

          {cwdNote && (
            <p className="new-session-note" role="status">{cwdNote}</p>
          )}
          {(projectError || error) && (
            <div className="new-session-error" role="alert">
              <span>{projectError || error}</span>
              {!preparing && !busy && (
                <button type="button" className="btn small" onClick={() => projectError ? setProjectLoadAttempt((n) => n + 1) : void refresh()}>重试</button>
              )}
            </div>
          )}
          <p id="new-session-message-hint" className="new-session-hint">
            {`Enter ${launchLabel} · Shift + Enter 换行${message.length > 0 ? ` · ${message.length} 字符` : ""}${messageUsesFile ? " · 长消息将通过临时文本文件发送" : ""}`}
          </p>
        </form>
      </div>

    </main>
  );
}
