import { listen } from "@tauri-apps/api/event";
import { citePanelSelection, type PanelCitation } from "./features/workbench/references";
import React from "react";
import ReactDOM from "react-dom/client";
import DesktopRestartDialog from "./features/sessions/DesktopRestartDialog";
import App from "./App";
import PanelWindow from "./features/workbench/PanelWindow";
import "./styles/tokens.css";
import "./styles/global.css";
import "./styles/layout.css";
import "./styles/components.css";

// Appearance 设置持久化在 localStorage；启动时先恢复，避免闪烁。
const theme = localStorage.getItem("noending.theme");
if (theme === "light" || theme === "dark") {
  document.documentElement.dataset.theme = theme;
}

const detached = /^#panel\/([\da-f-]{36})\/([\da-f-]{36})$/.exec(location.hash);
if (!detached) {
  void listen<PanelCitation>("panel-citation", ({ payload }) => {
    citePanelSelection(payload.sessionId, payload.text, payload.app);
  }).catch(()=>{});
}
ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    {detached ? <PanelWindow sessionId={detached[1]} panelId={detached[2]} /> : <>
      <App />
      <DesktopRestartDialog />
    </>}
  </React.StrictMode>
);
