import type { AgentHeartbeat, ScheduleFrequency, ScheduleDefinition, ScheduleTemplate, SessionSchedule, SessionScheduleDefinition } from "./types";
import { invalidateTargets } from "./app/removedTargets";
import { openDesktopSession } from "./app/desktopRestart";
import { invoke } from "@tauri-apps/api/core";
import type {
  AgentTool, AgentRuntimeDiscovery, AgentRuntimeOverrides, AgentRuntimeSettings,

  CwdResolution, IngestTaskStatus, LaunchResult, LocalDeletePreview, PathProbe,
  PermanentDeleteResult,
  Project, ProjectCardData, ProjectDetailData, ProjectFilePermissions, ProjectContextView, ProjectFileRoots, ProjectFileListing, ProjectFilePreview, ProjectUpdateOutcome,
  AddProjectPathResult,
  RecentWorkspacePath, WorkspaceSettings,

  Session, SessionListItem, SessionContextView, SessionDetail, SessionPermissions,
  SessionMessageMark, SessionMessageWindow, TurnIntermediates,
  SessionUpdateOutcome,
  Workstream, WorkstreamCardData, WorkstreamContext, WorkstreamContextView,
  WorkstreamUpdateOutcome,
} from "./types";

export const api = {
  getOperationStatus: () => invoke<import("./types").OperationStatus[]>("get_operation_status"),
  listSkills: (scope: import("./types").SkillScope) =>
    invoke<import("./types").SkillInventory>("list_skills", { scope }),
  listSkillCatalog: () =>
    invoke<import("./types").SkillInventory>("list_skill_catalog"),
  getSkillDetail: (id: string) =>
    invoke<import("./types").SkillDetailBundle | null>("get_skill_detail", { id }),
  registerSkillSource: (source: string, migrateSource: boolean) =>
    invoke<import("./types").SkillOperationResult>("register_skill_source", { source, migrateSource }),
  unregisterSkill: (id: string, removeLinks: boolean) =>
    invoke<import("./types").SkillOperationResult>("unregister_skill", { id, removeLinks }),
  disableSkillAll: (id: string) =>
    invoke<import("./types").SkillOperationResult>("disable_skill_all", { id }),
  enableSkillAll: (id: string) =>
    invoke<import("./types").SkillOperationResult>("enable_skill_all", { id }),
  enableSkillProjects: (projectIds: string[], id: string) =>
    invoke<import("./types").SkillOperationResult>("enable_skill_projects", { projectIds, id }),
  disableSkillProjects: (projectIds: string[], id: string) =>
    invoke<import("./types").SkillOperationResult>("disable_skill_projects", { projectIds, id }),
  skillUninstallPreview: (id: string) =>
    invoke<import("./types").SkillUninstallPreview>("skill_uninstall_preview", { id }),
  uninstallSkill: (id: string, revision: string, deleteSource: boolean) =>
    invoke<import("./types").SkillOperationResult>("uninstall_skill", { id, revision, deleteSource }),
  skillRegistrationPreview: (id: string) =>
    invoke<import("./types").SkillRegistrationPreview>("skill_registration_preview", { id }),
  registerDiscoveredSkill: (id: string, migrateSource: boolean) =>
    invoke<import("./types").SkillRegistrationResult>("register_discovered_skill", { id, migrateSource }),
  listPackages: () =>
    invoke<import("./types").PackageInventory>("list_packages"),
  getPackageDetail: (id: string) =>
    invoke<import("./types").PackageDetail | null>("get_package_detail", { id }),
  previewImportPackage: (path: string) =>
    invoke<import("./types").PackageImportPreview>("preview_import_package", { path }),
  uninstallPackage: (id: string) =>
    invoke<import("./types").PackageOperationResult>("uninstall_package", { id }),
  enablePackage: (id: string, revision: string) =>
    invoke<import("./types").PackageOperationResult>("enable_package", { id, revision }),
  disablePackage: (id: string, revision: string) =>
    invoke<import("./types").PackageOperationResult>("disable_package", { id, revision }),
  installLocalPackage: (path: string, agents: AgentTool[]) =>
    invoke<import("./types").PackageOperationResult>("install_local_package", { path, agents }),
  installLocalMarketplace: (path: string, selections: { agent: AgentTool; plugins: string[] }[]) =>
    invoke<import("./types").PackageOperationResult>("install_local_marketplace", { path, selections }),
  getSessionTerminalStates: (sessionIds: string[]) =>
    invoke<Record<string, import("./types").TerminalResumeState>>("get_session_terminal_states", { sessionIds }),
  // Project membership derives from paths; archive state is independent.
  listProjects: () => invoke<Project[]>("list_projects"),
  /** 一次拿完整 Board 数据，替代 1 + N 的 getProjectDetail。 */
  listProjectCards: () => invoke<ProjectCardData[]>("list_project_cards"),
  setProjectFilePermissions: (projectId: string, expected: ProjectFilePermissions, permissions: ProjectFilePermissions) =>
    invoke<void>("set_project_file_permissions", { projectId, expected, permissions }),
  getProjectDetail: (projectId: string) =>
    invoke<ProjectDetailData>("get_project_detail", { projectId }),
  getProjectFileRoots: (projectId: string) =>
    invoke<ProjectFileRoots | null>("get_project_file_roots", { projectId }),
  locateProjectFile: (projectId: string, path: string, cwd: string | null) =>
    invoke<{ rootId: string; path: string[] }[]>("locate_project_file", { projectId, path, cwd }),
  listProjectFiles: (projectId: string, rootId: string, path: string[], cursor: string | null) =>
    invoke<ProjectFileListing>("list_project_files", { projectId, rootId, path, cursor }),
  getProjectFileRevision: (projectId: string, rootId: string, path: string[]) =>
    invoke<string>("get_project_file_revision", { projectId, rootId, path }),
  readProjectFile: (projectId: string, rootId: string, path: string[]) =>
    invoke<ProjectFilePreview>("read_project_file", { projectId, rootId, path }),
  refreshProjectPaths: (projectId: string, manual: boolean) =>
    invoke<{ refreshed: boolean; moved_to: string | null; failed: number }>("refresh_project_paths", { projectId, manual }),
  renameProject: (projectId: string, name: string) =>
    invoke<Project>("rename_project", { projectId, name }),
  archiveProject: (projectId: string) => invoke<Project>("archive_project", { projectId }),
  restoreProject: (projectId: string) => invoke<Project>("restore_project", { projectId }),
  deleteProjectPermanently: async (projectId: string, replacement: import("./app/routes").Route = { view: "projects", scope: "archived" }) => {
    const result = await invoke<{ warnings: string[] }>("delete_project_permanently", { projectId });
    invalidateTargets({ projectIds: [projectId], replacement });
    return result;
  },
  addProjectPath: (path: string) =>
    invoke<AddProjectPathResult>("add_project_path", { path }),
  cleanMissingProjectPaths: (projectId: string) =>
    invoke<number>("clean_missing_project_paths", { projectId }),

  takeBackgroundSettingsRequest: () => invoke<boolean>("take_background_settings_request"),
  backgroundStatus: () => invoke<import("./types").BackgroundStatus>("background_status"),
  backgroundSetKeepRunning: (enabled: boolean) => invoke<void>("background_set_keep_running", { enabled }),
  backgroundSetStartOnLogin: (enabled: boolean) => invoke<void>("background_set_start_on_login", { enabled }),
  backgroundRestart: () => invoke<void>("background_restart"),
  backgroundQuit: () => invoke<void>("background_quit"),
  getWorkspaceSettings: () => invoke<WorkspaceSettings>("get_workspace_settings"),
  /** Open the active Home's Context extraction diagnostics folder. */
  openContextExtractionLogs: () => invoke<void>("open_context_extraction_logs"),
  /** Requests a relocation for the NEXT launch; `restart_required` says so. */
  setNoendingHome: (newHome: string) =>
    invoke<WorkspaceSettings>("set_noending_home", { newHome }),

  listWorkstreamCards: () => invoke<WorkstreamCardData[]>("list_workstream_cards"),
  createWorkstream: (title: string, description: string, projectIds: string[] = []) =>
    invoke<Workstream>("create_workstream", { title, description, projectIds }),
  /** 路径选择器的只读预览：这个字符串若作为工作路径会怎样、会投到哪个 Project。
   *  仅供建议——真正决定发生在 create 时。 */
  probeWorkspacePath: (path: string) =>
    invoke<PathProbe>("probe_workspace_path", { path }),
  /** Picker candidates: known WorkspacePaths + Session cwd history, ranked by
   *  recent activity. Pure reads. */
  listRecentWorkspacePaths: (limit = 8) =>
    invoke<RecentWorkspacePath[]>("list_recent_workspace_paths", { limit }),
  updateWorkstream: (workstream: Workstream, projectIds?: string[]) =>
    invoke<void>("update_workstream", { workstream, projectIds }),
  setWorkstreamProjects: (workstreamId: string,projectIds: string[]) =>
    invoke<void>("set_workstream_projects",{workstreamId,projectIds}),
  /** Archive blocks new sessions and preserves task data. */
  archiveWorkstream: (workstreamId: string) =>
    invoke<Workstream>("archive_workstream", { workstreamId }),
  restoreWorkstream: (workstreamId: string) =>
    invoke<Workstream>("restore_workstream", { workstreamId }),
  /** Only reachable for an archived Workstream; Sessions survive it. */
  deleteWorkstreamPermanently: async (workstreamId: string) => {
    await invoke<void>("delete_workstream_permanently", { workstreamId });
    invalidateTargets({ workstreamIds: [workstreamId], replacement: { view: "workstreams", scope: "archived" } });
  },

  getWorkstreamContext: (workstreamId: string) =>
    invoke<WorkstreamContext>("get_workstream_context", { workstreamId }),
  listSessions: (projectId?: string, agent?: AgentTool, scope?: "unarchived" | "archived" | "all", limit?: number) =>
    invoke<SessionListItem[]>("list_sessions", {
      projectId: projectId ?? null,
      agent: agent ?? null,
      scope: scope ?? null,
      limit: limit ?? null,
    }),
  getSessionCountsByTool: () => invoke<Partial<Record<AgentTool, number>>>("get_session_counts_by_tool"),
  getToolLatestActivities: () => invoke<Partial<Record<AgentTool, string>>>("get_tool_latest_activities"),
  // Session Lifecycle: UI 只提交 session id。没有删除 job，也不删来源：
  // NoEnding 不删 AgentTool 自有的源；permanent delete 是本地清除。
  archiveSession: (sessionId: string) => invoke<Session>("archive_session", { sessionId }),
  restoreSession: (sessionId: string) => invoke<Session>("restore_session", { sessionId }),
  /** 无状态预览：fresh root source verdict + counts，没有 job。 */
  getSessionLocalDeletePreview: (sessionId: string) =>
    invoke<LocalDeletePreview>("get_session_local_delete_preview", { sessionId }),
  /** 仅已归档的会话可永久删除；不删除 AgentTool 源文件。 */
  permanentlyDeleteSession: async (sessionId: string) => {
    const result = await invoke<PermanentDeleteResult>("permanently_delete_session", { sessionId });
    invalidateTargets({ sessionIds: [sessionId], terminalIds: result.terminal_ids,
      replacement: { view: "sessions", scope: "archived" } });
    return result;
  },
  getSessionDetail: (sessionId: string) => invoke<SessionDetail>("get_session_detail", { sessionId }),
  getSessionPermissions: (sessionId: string) => invoke<SessionPermissions>("get_session_permissions", { sessionId }),
  desktopLaunchStatus: (tool: AgentTool) => invoke<{ supported: boolean; enabled: boolean; connected: boolean }>("desktop_launch_status", { tool }),
  revealSessionSource: (sessionId: string) => invoke<void>("reveal_session_source", { sessionId }),
  /** 在系统默认浏览器打开 http(s) 链接（后端只放行 http/https）。 */
  openRemoteUrl: (url: string) => invoke<void>("open_remote_url", { url }),
  openPath: (path: string) => invoke<void>("open_path", { path }),
  /** Conversation 的一页（骨架：用户消息 + 每轮最终回复）：`beforeOrdinal` 取更早
   *  的一页，`afterOrdinal` 取更新的一页，都不传就是最新一页。中间回复不占页，
   *  挂在各条最终回复的 `turn` 摘要上，展开时走 getSessionTurnIntermediates。 */
  getSessionMessages: (
    sessionId: string,
    page: { beforeOrdinal?: number | null; afterOrdinal?: number | null; limit?: number; includeIntermediates?: boolean } = {},
  ) => invoke<SessionMessageWindow>("get_session_messages", {
    sessionId,
    beforeOrdinal: page.beforeOrdinal ?? null,
    afterOrdinal: page.afterOrdinal ?? null,
    limit: page.limit ?? null,
    includeIntermediates: page.includeIntermediates ?? null,
  }),
  getSessionMessageContext: (sessionId: string, messageId: string) =>
    invoke<SessionMessageWindow | null>("get_session_message_context", { sessionId, messageId }),
  /** 一轮展开后的中间回复：起点用户消息与最终回复之间的全部消息（旧→新）。 */
  getSessionTurnIntermediates: (sessionId: string, afterOrdinal: number, beforeOrdinal: number) =>
    invoke<TurnIntermediates>("get_turn_intermediates", { sessionId, afterOrdinal, beforeOrdinal }),
  /** 导航条的用户消息位置：当前会话里所有 user 消息，按顺序。 */
  getSessionUserMessageMarks: (sessionId: string) =>
    invoke<SessionMessageMark[]>("get_session_user_message_marks", { sessionId }),
  /** 摄入诊断：Settings 页面专用，默认只看 observation_count >= 2 的。 */  /** 添加或取消任务跟踪，不改变项目及目录。 */

  // Ingestion: 两个显式更新按钮 + 纯读取。后台摄入只由三个显式入口排队
  // （高级维护页）与两个自动触发（启动 / 回到前台的 freshness 回落）；普通页面打开从不触发。
  /** 增量同步全部已登记来源，与启动/前台自动同步共用范围。 */
  reconcileAll: () => invoke<{ queued: boolean }>("reconcile_all"),
  /** 高级维护：增量同步单个来源。 */
  reconcileSource: (sourceId: string) => invoke<{ queued: boolean }>("reconcile_source", { sourceId }),
  /** 高级维护：全量同步单个来源。 */
  reingestSource: (sourceId: string) => invoke<{ queued: boolean }>("reingest_source", { sourceId }),
  /** 单会话定向增量同步：重新读取该会话的成员文件并同步。 */
  refreshSession: (sessionId: string) =>
    invoke<{ queued: boolean }>("refresh_session", { sessionId }),
  /** 前台回落：只在距上次成功超过 freshness 阈值时才排队。 */
  appForeground: () => invoke<{ queued: boolean }>("app_foreground"),
  /** 最近一次后台摄入任务的结果（高级维护页展示）。 */
  getIngestionStatus: () => invoke<IngestTaskStatus | null>("get_ingestion_status"),


  // Explicit Context update (read + one-click update)
  /** Session 摘要 + 待更新状态。纯读取，不摄入、不调用模型。 */
  getSessionContext: (sessionId: string) =>
    invoke<SessionContextView>("get_session_context", { sessionId }),
  /** Workstream 当前 Context + revision + 待更新状态。纯读取。 */
  listTaskItems: (taskId: string) => invoke<import("./types").TaskItem[]>("list_task_items", { taskId }),
  createTaskItem: (taskId: string, content: import("./types").TaskItemCreate) =>
    invoke<import("./types").TaskItem>("create_task_item", { taskId, content }),
  updateTaskItem: (taskId: string, itemId: string, revision: number, patch: import("./types").TaskItemPatch) =>
    invoke<import("./types").TaskItem>("update_task_item", { taskId, itemId, revision, patch }),
  deleteTaskItem: (taskId: string, itemId: string, revision: number) =>
    invoke<void>("delete_task_item", { taskId, itemId, revision }),
  getWorkstreamContextState: (workstreamId: string) =>
    invoke<WorkstreamContextView>("get_workstream_context_state", { workstreamId }),
  /** 当前摘要与增量消息整合，最多启动一次 AgentTool。 */
  updateSessionContext: (sessionId: string) =>
    invoke<SessionUpdateOutcome>("update_session_context", { sessionId }),
  /** 从完整有效历史重新生成，不沿用当前摘要。 */
  regenerateSessionContext: (sessionId: string) =>
    invoke<SessionUpdateOutcome>("regenerate_session_context", { sessionId }),
  /** 一次点击 → 最多一次模型调用 → 相关 Session 摘要与 Workstream 状态一起更新。 */
  updateWorkstreamContext: (workstreamId: string) =>
    invoke<WorkstreamUpdateOutcome>("update_workstream_context", { workstreamId }),

  getProjectContextState: (projectId: string) =>
    invoke<ProjectContextView>("get_project_context_state", { projectId }),
  updateProjectContext: (projectId: string) =>
    invoke<ProjectUpdateOutcome>("update_project_context", { projectId }),
  regenerateProjectContext: (projectId: string) =>
    invoke<ProjectUpdateOutcome>("regenerate_project_context", { projectId }),

  regenerateWorkstreamContext: (workstreamId: string) =>
    invoke<WorkstreamUpdateOutcome>("regenerate_workstream_context", { workstreamId }),

  previewNewSession: (agent: AgentTool, cwd?: string, runtime?: AgentRuntimeOverrides) =>
    invoke<CwdResolution>("preview_new_session", {
      agent,
      runtime: runtime ?? null,
      cwd: cwd ?? null,
    }),

  /** AgentTool 图标「继续」按钮：在会话对应的桌面应用里打开。取消确认时返回 null。 */
  continueSessionDesktop: openDesktopSession,

  /** 新建会话的内嵌直启：prepare + 起一个未绑定会话的内嵌终端（会话身份由
   *  AgentTool 通知或预设原生 ID 与摄入记录精确匹配后绑定）。返回携带 terminal_id。 */
  launchEmbeddedNew: (agent: AgentTool, cwd?: string, initialMessage?: string, runtime?: AgentRuntimeOverrides) =>
    invoke<LaunchResult>("launch_embedded_new", {
      agent,
      runtime: runtime ?? null,
      cwd: cwd ?? null,
      initialMessage: initialMessage ?? null,
    }),
  /** 保留的内嵌终端（含已退出，新→旧）：侧边栏读这里；手动关闭才移除。 */
  terminalList: () =>
    invoke<import("./types").TerminalSummary[]>("terminal_list"),
  /** 重启此终端当前绑定会话的 AgentTool，返回新终端；失败保留旧终端以便重试。 */
  terminalReconnect: (terminalId: string, sessionId: string) =>
    invoke<import("./types").LaunchResult>("terminal_reconnect", { terminalId, sessionId }),
  /** 侧边栏「运行中」的显式关闭：杀进程并移除记录。 */
  terminalClose: (terminalId: string) =>
    invoke<import("./types").TerminalSummary>("terminal_close", { terminalId }),

  // 内嵌终端：终端子页的直启入口——prepare + embedded launch 一步完成（不走
  // 继续会话弹窗），之后通过 attach 协议接管。输出走
  // terminal-output://{id} / terminal-exit://{id} 事件。
  launchEmbeddedResume: (sessionId: string) =>
    invoke<LaunchResult>("launch_embedded_resume", { sessionId }),
  terminalAttach: (terminalId: string, consumerId?: string) =>
    invoke<import("./types").TerminalSnapshot>("terminal_attach", { terminalId, consumerId }),
  terminalActivitySeen: (terminalId: string, revision: number) =>
    invoke<void>("terminal_activity_seen", { terminalId, revision }),
  terminalInput: (terminalId: string, data: string, binary = false, inputRevision = 0) =>
    invoke<void>("terminal_input", { terminalId, data, binary, inputRevision }),
  terminalNotifications: (terminalId: string) => invoke<import("./types").TerminalNotifications>("terminal_notifications", { terminalId }),
  terminalSetManaged: (terminalId: string, identityRevision: number, managed: boolean) => invoke<import("./types").TerminalNotifications>("terminal_set_managed", { terminalId, identityRevision, managed }),
  workspaceLinks: () => invoke<import("./types").WorkspaceLinks>("workspace_links", {}),
  workspaceLinkEdit: (edit: import("./types").WorkspaceLinkEdit) =>
    invoke<import("./types").WorkspaceLinks>("workspace_link_edit", { edit }),
  workspaceLinkCandidates: (query: string) =>
    invoke<import("./types").WorkspaceCard[]>("workspace_link_candidates", { query }),
  workspaceMailbox: (session: string) =>
    invoke<import("./types").WorkspaceMailbox>("workspace_mailbox", { session }),
  workspaceSend: (session: string, address: string, message: string) =>
    invoke<import("./types").WorkspaceQueued>("workspace_send", { session, address, message }),
  /** 界面按最新消息优先分页；CLI/MCP 的查收顺序独立保留。 */
  mailboxList: (session: string, filter = "unread", cursor: number | null = null, limit = 50) => invoke<import("./types").MailboxPage>("mailbox_list", { session, filter, cursor, limit }),
  getSessionMailboxMessage: (sessionId: string, messageId: string) =>
    invoke<import("./types").MailboxMessage>("get_session_mailbox_message", { sessionId, messageId }),
  sendSummaryDelegation: (kind: import("./types").SummaryTargetKind, target: string, mode: "update" | "regenerate", recipient: string) =>
    invoke<void>("send_summary_delegation", { kind, target, mode, recipient }),
  latestSummaryDelegation: (kind: import("./types").SummaryTargetKind, target: string) =>
    invoke<import("./types").SummaryDelegation | null>("latest_summary_delegation", { kind, target }),
  mailboxSend: (session: string, body: string) => invoke<import("./types").MailboxMessage>("mailbox_send", { session, body }),
  mailboxEdit: (terminalId: string, identityRevision: number, messageId: string, revision: number, body: string | null) => invoke<import("./types").MailboxMessage | null>("mailbox_edit", { terminalId, identityRevision, messageId, revision, body }),
  terminalSendMessage: (terminalId: string, identityRevision: number, body: string, delivery: import("./types").TerminalMessageDelivery) => invoke<void>("terminal_send_message", { terminalId, identityRevision, body, delivery }),
  mailboxRemind: (terminalId: string) => invoke<void>("mailbox_remind", { terminalId }),
  terminalManagementHint: (skip?: boolean) => invoke<boolean>("terminal_management_hint", { skip }),
  // 协作室：读取不隐式创建房间；首次开启前 room=null。
  collaborationRoomGet: (taskId: string) =>
    invoke<import("./types").CollaborationRoomView>("collaboration_room_get", { taskId }),
  collaborationCandidates: (taskId: string, cursor: string | null = null, limit = 20, projectId: string | null = null, query: string | null = null, agentId: string | null = null) =>
    invoke<import("./types").CollaborationCandidatePage>("collaboration_candidates", { taskId, cursor, limit, projectId, query, agentId }),
  collaborationRoomStart: (
    taskId: string,
    members: import("./types").CollaborationStartedMember[],
    expectedRevision: number,
    requestId: string,
    coordinatorSessionId: string | null = null,
    initialMessage: string | null = null,
  ) => invoke<import("./types").CollaborationRoomView>("collaboration_room_start", {
    taskId, members, coordinatorSessionId, expectedRevision, initialMessage, requestId,
  }),
  collaborationRoomStop: (roomId: string, runId: string, expectedRevision: number, requestId: string) =>
    invoke<import("./types").CollaborationRoomView>("collaboration_room_stop", { roomId, runId, expectedRevision, requestId }),
  collaborationRoomCoordinator: (
    roomId: string,
    runId: string,
    sessionId: string | null,
    expectedRevision: number,
    requestId: string,
  ) => invoke<import("./types").CollaborationRoomView>("collaboration_room_coordinator", {
    roomId, runId, sessionId, expectedRevision, requestId,
  }),
  collaborationRoomSend: (roomId: string, runId: string, body: string, requestId: string) =>
    invoke<import("./types").CollaborationMessage>("collaboration_room_send", { roomId, runId, body, requestId }),
  collaborationMemberWake: (roomId: string, runId: string, sessionId: string, requestId: string) =>
    invoke<import("./types").CollaborationMemberState>("collaboration_member_wake", { roomId, runId, sessionId, requestId }),
  collaborationRoomMessages: (roomId: string, runId: string | null = null, cursor: string | null = null, limit = 30) =>
    invoke<import("./types").CollaborationMessagePage>("collaboration_room_messages", { roomId, runId, cursor, limit }),
  terminalCacheImage: (terminalId: string, image: { mime: string; data_base64: string }) =>
    invoke<string>("terminal_cache_image", { terminalId, image }),
  terminalAcknowledgeOutput: (terminalId: string, offset: number, consumerId: string) =>
    invoke<void>("terminal_acknowledge_output", { terminalId, offset, consumerId }),
  terminalReleaseOutput: (terminalId: string, consumerId: string) =>
    invoke<void>("terminal_release_output", { terminalId, consumerId }),
  terminalResize: (terminalId: string, cols: number, rows: number) =>
    invoke<void>("terminal_resize", { terminalId, cols, rows }),
  // 原生读取系统剪贴板的非空文本；图片由 AgentTool TUI 自己处理。
  readClipboardForTerminal: () =>
    invoke<string | null>("read_clipboard_for_terminal"),
  writeClipboardForTerminal: (text: string) =>
    invoke<void>("write_clipboard_for_terminal", { text }),

  listIngestSources: () =>
    invoke<import("./types").IngestSource[]>("list_ingest_sources"),
  addIngestSource: (agent: AgentTool, path: string) =>
    invoke<import("./types").IngestSource>("add_ingest_source", { agent, path }),
  removeIngestSource: (sourceId: string) =>
    invoke<void>("remove_ingest_source", { sourceId }),

  lookupNavigation: (query: string) => invoke<import("./types").NavigationResults>("lookup_navigation", { query }),
  searchHistoryMessages: (query: string, sessionId?: string) =>
    invoke<import("./types").MessageSearchResults>("search_history_messages", { query, sessionId }),
  searchSessionMailbox: (sessionId: string, query: string) =>
    invoke<import("./types").MessageSearchResults>("search_session_mailbox", { sessionId, query }),
  matchObjects: (kind: import("./types").NavigationItem["kind"], query: string, candidateIds: readonly string[]) => invoke<string[]>("match_objects", { kind, query, candidateIds }),
  waitForStartupToolDetection: () => invoke<void>("wait_for_startup_tool_detection"),
  getToolStatus: () =>
    invoke<Record<string, import("./types").AgentToolStatusEntry>>("get_tool_status"),

  redetectTool: (agent: AgentTool) => invoke<AgentRuntimeSettings>("redetect_tool", { agent }),

  getDefaultTool: () => invoke<AgentTool | null>("get_default_tool"),

  getExtractionSettings: () => invoke<import("./types").ExtractionSettings>("get_extraction_settings"),
  setExtractionSettings: (settings: import("./types").ExtractionSettings) =>
    invoke<import("./types").ExtractionSettings>("set_extraction_settings", { settings }),

  getToolRuntimeSettings: (agent: AgentTool) =>
    invoke<AgentRuntimeSettings>("get_tool_runtime_settings", { agent }),
  refreshToolRuntimeOptions: (agent: AgentTool) =>
    invoke<AgentRuntimeDiscovery>("refresh_tool_runtime_options", { agent }),

  previewSchedule: (frequency: ScheduleFrequency) => invoke<number | null>("preview_schedule", { frequency }),
  listScheduleTemplates: () => invoke<ScheduleTemplate[]>("list_schedule_templates"),
  saveScheduleTemplate: (id: string | null, definition: ScheduleDefinition) =>
    invoke<string>("save_schedule_template", { id, definition }),
  deleteScheduleTemplate: (id: string) => invoke<void>("delete_schedule_template", { id }),
  applyScheduleTemplate: (id: string) => invoke<number>("apply_schedule_template", { id }),
  publishSessionSchedule: (sessionId: string, id: string, newTemplate: boolean) =>
    invoke<void>("publish_session_schedule", { sessionId, id, newTemplate }),
  listSessionSchedules: (sessionId: string) => invoke<SessionSchedule[]>("list_session_schedules", { sessionId }),
  listAgentHeartbeats: (agentId: string) => invoke<AgentHeartbeat[]>("list_agent_heartbeats", { agentId }),
  saveSessionSchedule: (sessionId: string, id: string | null, definition: SessionScheduleDefinition, templateId: string | null) =>
    invoke<void>("save_session_schedule", { sessionId, id, definition, templateId }),
  triggerSessionSchedule: (sessionId: string, id: string) =>
    invoke<string>("trigger_session_schedule", { sessionId, id }),
  setSessionScheduleEnabled: (sessionId: string, id: string, enabled: boolean) =>
    invoke<void>("set_session_schedule_enabled", { sessionId, id, enabled }),
  deleteSessionSchedule: (sessionId: string, id: string) => invoke<void>("delete_session_schedule", { sessionId, id }),
  createAgentProfile: (input: import("./types").CreateAgentInput) =>
    invoke<Project>("create_agent_profile", { input }),
  updateAgentProfile: (id: string, revision: string | null, patch: import("./types").AgentPatch) =>
    invoke<import("./types").ProjectAgent>("update_agent_profile", { id, revision, patch }),
  prepareAgentFiles: (id: string) =>
    invoke<import("./types").ProjectAgent>("prepare_agent_files", { id }),
  listAgentTemplates: () => invoke<import("./types").AgentTemplateCatalog>("list_agent_templates"),
  saveAgentTemplate: (input: import("./types").AgentTemplateInput, version?: import("./types").AgentTemplateVersion) =>
    invoke<import("./types").AgentTemplate>("save_agent_template", { input, version: version ?? null }),
  deleteAgentTemplate: (version: import("./types").AgentTemplateVersion) =>
    invoke<void>("delete_agent_template", { version }),
  listRoleTemplates: () => invoke<import("./types").RoleTemplateCatalog>("list_role_templates"),
  getRoleTemplate: (id: string) => invoke<import("./types").RoleTemplate | null>("get_role_template", { id }),
  roleTemplateApplications: (version: import("./types").RoleVersion) =>
    invoke<import("./types").RoleTemplateApplications>("role_template_applications", { version }),
  saveRoleTemplate: (input: { template_name: string; content: import("./types").RoleContent }, version?: import("./types").RoleVersion) =>
    invoke<import("./types").RoleTemplate>("save_role_template", { input, version: version ?? null }),
  deleteRoleTemplate: (version: import("./types").RoleVersion) =>
    invoke<void>("delete_role_template", { version }),
  applyRoleTemplate: (version: import("./types").RoleVersion, teamRoles: import("./types").TeamRoleApplicationVersion[]) =>
    invoke<import("./types").RoleTemplateApplyResult>("apply_role_template", { version, teamRoles }),
  listTeams: () => invoke<import("./types").TeamCatalog>("list_teams"),
  listAgentBoardProfiles: () => invoke<import("./types").AgentBoardProfile[]>("list_agent_board_profiles"),
  listTeamAgents: () => invoke<import("./types").TeamAgent[]>("list_team_agents"),
  getTeam: (id: string) => invoke<import("./types").Team | null>("get_team", { id }),
  changeTeam: (version: import("./types").RoleVersion, edit: import("./types").TeamEdit) =>
    invoke<import("./types").Team>("change_team", { version, edit }),
};

export type { AgentTool };
