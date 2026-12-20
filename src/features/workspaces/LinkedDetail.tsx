import { useMemo, useState } from "react";
import type { LinkedRoute, Route } from "../../app/routes";
import Icon from "../../components/Icon";
import EmptyState from "../../components/EmptyState";
import PageHeader from "../../layout/PageHeader";
import MobileApp from "../../mobile/MobileApp";
import type { Destination } from "./clients";
import { DeviceMark, useLinked } from "./linked";

const labels = { session: "会话", project: "项目", task: "任务", agent: "智能体" };
const icons = { session: "chat", project: "project", task: "tasks", agent: "spark" } as const;

export default function LinkedDetail({ route, navigate }: { route: LinkedRoute; navigate: (next: Route) => void }) {
  const { origin, target } = route;
  const source = useLinked().find(s => s.origin === origin);
  const [connection, setConnection] = useState<HTMLDivElement | null>(null);
  const desktop = useMemo(() => ({
    target, directory: source?.grant ? { grant: source.grant, sessions: source.sessions } : undefined,
    open: (next: Destination) => navigate({ view: "linked", origin, target: next }),
  }), [navigate, origin, target, source]);
  if (!source) return <div className="main"><EmptyState title="此工作区已移除" hint="可在左下角的互联工作区中重新添加。" /></div>;
  const name = source.sessions.find(s => target.kind === "session" && target.id === s.id)?.title;
  return <div className="main fill linked-detail">
    <PageHeader title={source.state === "online" ? name || target.title || labels[target.kind] : labels[target.kind]}
      icon={<Icon name={icons[target.kind]} />}
      actions={<><DeviceMark {...source} /><div className="linked-connection" ref={setConnection} /></>} />
    <MobileApp desktop={desktop} memory={source.memory} api={source.api} connectionSlot={connection} />
  </div>;
}
