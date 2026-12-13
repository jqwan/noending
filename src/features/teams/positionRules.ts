import type { TeamPosition, TeamPositionKind } from "../../types";

export const positionPermissions = {
  chief: {
    label: "总负责人",
    description: "负责团队调度，可管理成员、为成员新建会话，按授权任免项目和任务负责人。可查阅普通项目的任务和摘要。",
  },
  project_lead: {
    label: "项目负责人",
    description: "管理所负责的项目，可查阅其会话原文和摘要。若负责某项任务关联的全部项目，可按授权任免该任务的负责人。",
  },
  task_lead: {
    label: "任务负责人",
    description: "管理所负责的任务和交付，可查阅任务资料和参与协作的普通项目会话。",
  },
} satisfies Record<TeamPositionKind, { label: string; description: string }>;

export function positionLabel(position: Pick<TeamPosition, "kind" | "name">) {
  if (position.kind === "chief") return positionPermissions.chief.label;
  return `${positionPermissions[position.kind].label} · ${position.name}`;
}

export function incompatiblePositions(left: TeamPositionKind, right: TeamPositionKind) {
  return left !== right && (left === "chief" || right === "chief");
}
