import DialogActions from "../../components/DialogActions";
import { useEffect, useState } from "react";
import type { LaunchResult } from "../../types";
import { Modal } from "../../components/common";
import { showToast } from "../../components/Toast";

/** 启动结果：这次启动经过哪些步骤、执行的命令与说明。 */
function LaunchResultModal({ result, onClose }: {
  result: LaunchResult;
  onClose: () => void;
}) {
  return (
    <Modal title="启动详情" onClose={onClose}>
      <div className="ui-form">
        <div className="dialog-field">
          <div><span className="badge accent">已通过 {result.launched_via} 启动</span></div>
          {result.note && <p className="detail-description">{result.note}</p>}
        </div>
        <div className="dialog-field">
          <h3 className="dialog-form-group">执行的命令</h3>
          <code className="inset-card compact mono detail-description">{result.command_line}</code>
        </div>
      </div>
      <DialogActions>
        <button className="btn primary" onClick={onClose}>关闭</button>
      </DialogActions>
    </Modal>
  );
}

let openDetails: ((r: LaunchResult) => void) | null = null;

/** 从任何调用点打开「启动详情」— host 挂在 AppShell，页面卸载也不受影响。 */
function showLaunchDetails(result: LaunchResult) {
  openDetails?.(result);
}

/** 常规模式：New / Resume 成功只弹 toast，「查看详情」是可选入口。 */
export function announceLaunch(verb: string, result: LaunchResult) {
  showToast(`已通过 ${result.launched_via} ${verb}`, {
    label: "查看详情",
    onClick: () => showLaunchDetails(result),
  });
}

/** AppShell 挂载的全局详情入口（launch diagnostics）。 */
export function LaunchDetailsHost() {
  const [result, setResult] = useState<LaunchResult | null>(null);

  useEffect(() => {
    openDetails = setResult;
    return () => {
      openDetails = null;
    };
  }, []);

  if (!result) return null;
  return <LaunchResultModal result={result} onClose={() => setResult(null)} />;
}
