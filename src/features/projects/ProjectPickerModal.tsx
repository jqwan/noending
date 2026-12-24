import { SearchField } from "../../components/BoardToolbar";
import DialogChoice from "../../components/DialogChoice";
import Notice from "../../components/Notice";
import DialogActions from "../../components/DialogActions";
import { useEffect, useMemo, useRef, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { peerAddress } from "../../taskLabels";
import { api } from "../../api";
import Icon from "../../components/Icon";
import { Modal } from "../../components/common";
import { ReadFailure } from "../../components/ActionDialog";
import { DeviceMark } from "../workspaces/linked";
import { hasLocalTaskProject, projectLabel, useTaskProjects } from "../workstreams/taskPeers";
import type { ProjectCardData, TaskProjectOption, WorkstreamProject } from "../../types";

export default function ProjectPickerModal({
  initialSelectedIds,
  initialProjects = [],
  onClose,
  onConfirm,
  title = "选择关联项目",
  projects: passedProjects,
  onProjectsChange,
  allowCreate = true,
  allowAgent = false,
}: {
  initialSelectedIds: string[];
  initialProjects?: WorkstreamProject[];
  onClose: () => void;
  onConfirm: (selectedIds: string[], remote: WorkstreamProject[]) => void | Promise<void>;
  title?: string;
  projects?: ProjectCardData[];
  onProjectsChange?: (projects: ProjectCardData[]) => void;
  allowCreate?: boolean;
  allowAgent?: boolean;
}) {
  const { options, failed, retry } = useTaskProjects();
  const [selected, setSelected] = useState<string[]>(initialSelectedIds);
  const [projects, setProjects] = useState<ProjectCardData[]>(passedProjects ?? []);
  const [loading, setLoading] = useState(!passedProjects);
  const [search, setSearch] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [loadError, setLoadError] = useState("");
  const pending = useRef(false);

  useEffect(() => {
    setLoadError("");
    if (passedProjects) {
      setProjects(passedProjects);
      setLoading(false);
      return;
    }
    let active = true;
    setLoading(true);
    api.listProjectCards()
      .then((p) => {
        if (active) {
          setProjects(p);
          onProjectsChange?.(p);
          setLoading(false);
        }
      })
      .catch((e) => {
        if (active) {
          setLoadError(String(e));
          setLoading(false);
        }
      });
    return () => {
      active = false;
    };
  }, [passedProjects, onProjectsChange]);

  const sortedProjects = useMemo(() => {
    return projects.filter(p => p.id !== "noending-system" && (!p.is_agent || allowAgent)).sort((a, b) => {
      const aTime = a.last_activity_at || a.updated_at || a.created_at || "";
      const bTime = b.last_activity_at || b.updated_at || b.created_at || "";
      const cmp = bTime.localeCompare(aTime);
      return cmp !== 0 ? cmp : a.name.localeCompare(b.name);
    });
  }, [projects, allowAgent]);

  const filteredProjects = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return sortedProjects;
    return sortedProjects.filter((p) => p.name.toLowerCase().includes(q));
  }, [sortedProjects, search]);
  const remoteProjects = useMemo(() => {
    const rows = new Map((options ?? []).map(p => [p.id, p]));
    // An unavailable association can be kept, removed or restored before confirming.
    const saved = initialSelectedIds.filter(id => peerAddress(id) && !rows.has(id))
      .map(id => initialProjects.find(p => p.id === id) ?? { id, name: id });
    const chosen = new Set(selected);
    const matches = (p?: TaskProjectOption) => !!p?.matching_project_ids.some(id => chosen.has(id));
    return [...rows.values(), ...saved].map(p => ({
      id: p.id, ...projectLabel(p), available: rows.has(p.id), sameRepo: matches(rows.get(p.id)),
    })).sort((a, b) => Number(b.sameRepo) - Number(a.sameRepo));
  }, [options, initialProjects, initialSelectedIds, selected]);
  const filteredRemote = remoteProjects.filter(p =>
    (p.label + " " + p.id).toLowerCase().includes(search.trim().toLowerCase()));
  const missingIds = loading || loadError || search.trim() ? [] : selected.filter(id => !peerAddress(id) && !projects.some(project => project.id === id));
  const hasRows = filteredProjects.length + filteredRemote.length + missingIds.length > 0;
  const loadingRemote = !options && !failed;
  const hasLocal = hasLocalTaskProject(selected);
  const agentSelected = projects.some(p => p.is_agent && selected.includes(p.id));
  const selectionText = !hasLocal ? "至少选择一个本地项目" : "已选 " + selected.length + " 个项目";
  const canAdd = (p: ProjectCardData) => p.visibility !== "archived" && p.id !== "noending-system"
    && (p.is_agent ? allowAgent && !selected.length : !agentSelected);
  const toggle = (id: string) => setSelected(ids => ids.includes(id) ? ids.filter(value => value !== id) : [...ids, id]);

  const browse = async () => {
    if (pending.current) return;
    pending.current = true;
    setBusy(true);
    setError("");
    try {
      const path = await open({ directory: true, multiple: false, title: "选择项目目录" });
      if (!path) return;
      const result = await api.addProjectPath(Array.isArray(path) ? path[0] : path);
      const nextProjects = await api.listProjectCards();
      const project = nextProjects.find(p => p.id === result.project_id);
      if (!project || (!selected.includes(project.id) && !canAdd(project))) {
        setError("当前任务无法关联该项目，请选择其他目录。");
        return;
      }
      setProjects(nextProjects);
      setLoadError("");
      onProjectsChange?.(nextProjects);
      setSelected((ids) => (ids.includes(result.project_id) ? ids : [...ids, result.project_id]));
    } catch (e) {
      setError(String(e));
    } finally {
      pending.current = false;
      setBusy(false);
    }
  };

  const handleConfirm = async () => {
    if (pending.current || !hasLocal) return;
    pending.current = true;
    setBusy(true);
    setError("");
    try {
      await onConfirm(selected, remoteProjects.filter(p => selected.includes(p.id)));
      onClose();
    } catch (e) {
      setError(String(e));
    } finally {
      pending.current = false;
      setBusy(false);
    }
  };

  return (
    <Modal title={title} onClose={onClose} closeDisabled={busy}>
      <div className="dialog-picker task-project-picker">
        <SearchField label="搜索项目" placeholder="按项目或设备名称搜索" value={search} onChange={setSearch}
          disabled={busy} dialogAutoFocus />
        <div className="small muted" role="status">{selectionText}
          {allowAgent && sortedProjects.some(p => p.is_agent) && " · 智能体项目需单独关联"}
        </div>
        {loading && <p className="detail-empty" role="status">正在加载项目…</p>}
        {!loading && !loadingRemote && !hasRows && <p className="detail-empty">
          {search.trim() ? "没有匹配的项目。" : "暂无项目。"}
        </p>}
        {hasRows && <div className="dialog-picker-list" role="group" aria-label="可关联项目" tabIndex={0}>
          {filteredProjects.map(project => <DialogChoice key={project.id} icon={project.is_agent ? "spark" : "project"} name={project.name}
            checked={selected.includes(project.id)} disabled={busy || (!selected.includes(project.id) && !canAdd(project))}
            status={project.visibility === "archived" ? <span className="badge">已归档</span> : project.is_agent && <span className="badge accent">智能体</span>}
            onChange={() => toggle(project.id)} />)}
          {filteredRemote.map(({ id, name, workspace, label, available, sameRepo }) => (
            <DialogChoice key={id} icon="project" name={name} ariaLabel={label}
              status={workspace && <DeviceMark name={workspace} />}
              description={!available && !loadingRemote ? "远程项目暂不可用" : sameRepo && "与已选本机项目同仓库"}
              checked={selected.includes(id)} disabled={busy || agentSelected} onChange={() => toggle(id)} />
          ))}
          {missingIds.map(id => <DialogChoice key={id} icon="project"
            name={`已移除的项目 · ${id.slice(0, 8)}`} checked disabled={busy}
            onChange={() => setSelected(ids => ids.filter(value => value !== id))} />)}
        </div>}
        {loadingRemote && <p className="small muted" role="status">正在读取互联项目…</p>}
        {failed && <ReadFailure message="互联项目读取失败，原有关联已保留。" retry={retry} />}
        {(loadError || error) && <Notice>{loadError || error}</Notice>}
      </div>
      <DialogActions>
        {allowCreate && <button type="button" className="btn ghost dialog-actions-leading" disabled={busy || agentSelected} onClick={() => void browse()}>
          <Icon name="plus" />新增项目
        </button>}
        <button type="button" className="btn" disabled={busy} onClick={onClose}>取消</button>
        <button type="button" className="btn primary" disabled={busy || loading || !!loadError || !hasLocal} onClick={() => void handleConfirm()}>
          {busy ? "保存中…" : "确定"}
        </button>
      </DialogActions>
    </Modal>
  );
}
