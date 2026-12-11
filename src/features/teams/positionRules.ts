import type { TeamPosition, TeamPositionKind } from "../../types";

export const positionPermissions = {
  chief: {
    label: "总负责人",
    description: "查阅工作区普通项目的任务和摘要，统筹项目及任务。会话原文按该会话的基础范围查阅。可以任免总务处、专项组、项目和任务职位。",
  },
  office: {
    label: "总务处职位",
    description: "查阅工作区普通项目的任务、会话原文和摘要，协调项目及任务。可以任免项目负责人和任务负责人。",
  },
  project_lead: {
    label: "项目负责人",
    description: "查阅并推进所负责的项目，可查阅其会话原文和摘要。任务关联的所有项目都由该智能体负责时，可以任免该任务的负责人。",
  },
  task_lead: {
    label: "任务负责人",
    description: "管理所负责的任务和交付，可查阅任务资料和普通项目的任务协作会话。整个项目的会话原文由项目范围授权。",
  },
  specialist: {
    label: "专项组职位",
    description: "查阅工作区普通项目的任务、会话原文和摘要，可以发信并参与受邀协作。修改任务、任免职位和调度终端需要其他相应的权限。",
  },
} satisfies Record<TeamPositionKind, { label: string; description: string }>;

export function positionLabel(position: Pick<TeamPosition, "kind" | "name">) {
  if (position.kind === "chief") return positionPermissions.chief.label;
  return `${positionPermissions[position.kind].label} · ${position.name}`;
}

export function incompatiblePositions(left: TeamPositionKind, right: TeamPositionKind) {
  return left !== right && left !== "specialist" && right !== "specialist";
}
