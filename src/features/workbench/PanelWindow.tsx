import { useEffect, useState } from "react";
import { api } from "../../api";
import { useWorkspace } from "./model";
import Surface from "./Surface";
import Notice from "../../components/Notice";
import "./workbench.css";

export default function PanelWindow({ sessionId, panelId }: { sessionId: string; panelId: string }) {
  const { state, write, error, refresh } = useWorkspace(sessionId, true);
  const [cwd, setCwd] = useState("");
  const tab = state?.panels.find((t) => t.id === panelId);
  const app = state?.apps.find((a) => a.id === tab?.app_id);
  useEffect(() => {
    if (tab) document.title = app?.name || tab.title;
    if (tab?.kind !== "terminal") return;
    void api
      .getSessionDetail(sessionId)
      .then((detail) => setCwd(detail.session.cwd || detail.workspace_path?.canonical_path || ""))
      .catch(() => setCwd(""));
  }, [tab?.kind, tab?.title, sessionId, app?.name]);
  return (
    <main className="wb-window">
      {error && (
        <Notice>
          {error}{" "}
          <button className="btn small" onClick={refresh}>
            重试
          </button>
        </Notice>
      )}
      {tab ? (
        <Surface
          sessionId={sessionId}
          active
          tab={tab}
          app={app}
          revision={state!.revision}
          write={write}
          cwd={cwd}
          detached
        />
      ) : (
        <div className="detail-empty">{state ? "标签已关闭" : "正在读取…"}</div>
      )}
    </main>
  );
}
