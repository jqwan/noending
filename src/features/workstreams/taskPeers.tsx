import { useEffect, useState } from "react";
import { peerAddress } from "../../taskLabels";
import { api } from "../../api";
import type { TaskProjectOption, WorkstreamProject } from "../../types";
import { DeviceMark } from "../workspaces/linked";

export function hasLocalTaskProject(ids: string[]) {
  return ids.some(id => id && id !== "noending-system" && !id.startsWith("peer:"));
}

export function projectLabel(project: WorkstreamProject) {
  const ref = peerAddress(project.id);
  const workspace = ref && (project.workspace || "远程设备 " + ref.peer.slice(0, 8));
  const name = ref && (!project.name || project.name === project.id)
    ? "远程项目 " + ref.id.slice(0, 8) : project.name || project.id;
  return { name, workspace, label: workspace ? name + " · " + workspace : name };
}

export function TaskSession({ address, projects }: { address: string | null; projects: WorkstreamProject[] }) {
  if (!address) return <>未指定会话</>;
  const ref = peerAddress(address);
  if (!ref) return <>{address}</>;
  const workspace = projects.find(p => peerAddress(p.id)?.peer === ref.peer)?.workspace;
  return <span title={address}>
    远程会话 · {ref.id.slice(0, 8)} <DeviceMark name={workspace || "远程设备 " + ref.peer.slice(0, 8)} />
  </span>;
}

export function useTaskProjects() {
  const [options, setOptions] = useState<TaskProjectOption[]>();
  const [failed, setFailed] = useState(false);
  const [revision, setRevision] = useState(0);
  useEffect(() => {
    let active = true;
    setFailed(false);
    api.taskProjects().then(rows => {
      if (active) setOptions(rows.filter(p => peerAddress(p.id)));
    }, () => {
      if (active) setFailed(true);
    });
    return () => { active = false; };
  }, [revision]);
  return { options, failed, retry: () => setRevision(n => n + 1) };
}
