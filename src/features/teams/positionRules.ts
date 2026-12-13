import type { TeamInput, TeamLabels, TeamPosition, TeamPositionKind } from "../../types";

export const defaultLabels: TeamLabels = {
  user: "用户", chief: "总负责人", member: "成员", project_lead: "项目负责人", task_lead: "任务负责人",
};

export function teamLabels(team?: Pick<TeamInput, "labels">) {
  return team?.labels ?? defaultLabels;
}

export const positionKinds = ["chief", "project_lead", "task_lead"] as const;

export function positionLabel(position: Pick<TeamPosition, "kind" | "name">, team: Pick<TeamInput, "labels">) {
  const label = teamLabels(team)[position.kind];
  return position.kind === "chief" ? label : `${label} · ${position.name}`;
}

export function incompatiblePositions(left: TeamPositionKind, right: TeamPositionKind) {
  return left !== right && (left === "chief" || right === "chief");
}

export function permissionDescription(kind: TeamPositionKind, team: Pick<TeamInput, "labels">) {
  const labels = teamLabels(team);
  if (kind === "task_lead") return "管理所负责的任务和交付，可查阅任务资料和参与协作的普通项目会话。";
  if (kind === "project_lead") return "管理所负责的项目，可查阅其会话原文和摘要。若负责某项任务关联的全部项目，可按授权任免该任务的负责人。";
  const roles = labels.project_lead === defaultLabels.project_lead && labels.task_lead === defaultLabels.task_lead
    ? "项目和任务负责人" : `${labels.project_lead}和${labels.task_lead}`;
  return `可编辑团队简介、协作约定和职位职责，管理${labels.member}、为${labels.member}新建会话，按授权任免${roles}。可查阅普通项目的任务和摘要。`;
}
