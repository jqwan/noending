import React from "react";
import ReactDOM from "react-dom/client";
import WorkspaceHub from "../features/workspaces/WorkspaceHub";
import { browserProvider } from "../features/workspaces/clients";
import { mobileApi } from "./api";
import "../styles/tokens.css";
import "../styles/global.css";
import "../styles/components.css";
import "./mobile.css";

// Previous versions saved personal tokens in this database.
try { indexedDB.deleteDatabase("noending.devices"); } catch { /* storage disabled */ }
if (location.hash.startsWith("#pair=")) history.replaceState(null, "", location.pathname);
ReactDOM.createRoot(document.getElementById("root")!).render(<React.StrictMode><WorkspaceHub provider={browserProvider(mobileApi)} /></React.StrictMode>);

if (import.meta.env.PROD && "serviceWorker" in navigator) {
  void navigator.serviceWorker.register("/mobile/sw.js", { scope: "/mobile/" }).catch(() => {
    // Storage restrictions must not prevent online use.
  });
}
