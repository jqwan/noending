import type { LinkedRoute, Route } from "../../app/routes";
import EmptyState from "../../components/EmptyState";
import { useLinked } from "./linked";
import LinkedBoardDetail from "./LinkedBoardDetail";
import LinkedSession from "./LinkedSession";

export default function LinkedDetail({ route, navigate }: { route: LinkedRoute; navigate: (next: Route) => void }) {
  const source = useLinked().find(s => s.origin === route.origin);
  if (!source) return <div className="main"><EmptyState title="此工作区已移除" hint="可在左下角的互联工作区中重新添加。" /></div>;
  if (route.target.kind !== "session" || !route.target.id)
    return <LinkedBoardDetail key={route.origin} route={route} navigate={navigate} source={source} />;
  return <LinkedSession key={route.origin} id={route.target.id} target={route.target} navigate={navigate} source={source} />;
}
