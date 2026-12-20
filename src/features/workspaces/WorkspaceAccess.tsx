import { useEffect } from "react";
import { Modal } from "../../components/common";
import { showToast } from "../../components/Toast";
import { useLoadingDelay } from "../../hooks/useLoadingDelay";
import { AccessView } from "../../mobile/MobileApp";
import { useLinked } from "./linked";

// Connecting a computer should not replace the current page or its draft.
export default function WorkspaceAccess({ origin, close }: { origin: string; close: () => void }) {
  const source = useLinked().find(item => item.origin === origin);
  const checking = source?.state === "checking";
  const showProgress = useLoadingDelay(checking);
  useEffect(() => {
    if (source?.state === "online") {
      showToast(`已连接 ${source.name}，可在侧栏和看板中查看`);
      close();
    } else if (!source) close();
  }, [source, close]);
  if (!source || source.state === "online" || (checking && !showProgress)) return null;
  const refresh = () => source.onGrantChange?.();
  return <Modal title={source.name} onClose={close}>
    {checking ? <p role="status">正在连接工作区…</p> : source.access ?
      <AccessView inline api={source.api} status={source.access} online reconnect={refresh} /> :
      <><p>暂时无法打开此工作区，请检查目标电脑的连接和授权。</p>
        <button className="btn" onClick={refresh}>重新连接</button></>}
  </Modal>;
}
