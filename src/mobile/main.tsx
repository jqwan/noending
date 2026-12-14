import React from "react";
import ReactDOM from "react-dom/client";
import WorkspaceHub from "../features/workspaces/WorkspaceHub";
import { browserProvider } from "../features/workspaces/clients";
import { mobileApi } from "./api";
import "../styles/tokens.css";
import "../styles/global.css";
import "../styles/components.css";
import "./mobile.css";

// The QR fragment never reaches the HTTP server, logs or cache keys.
const initialCode = /^#pair=([0-9A-F]{8})$/i.exec(location.hash)?.[1].toUpperCase();
if (location.hash.startsWith("#pair=")) history.replaceState(null, "", location.pathname);
ReactDOM.createRoot(document.getElementById("root")!).render(<React.StrictMode><WorkspaceHub provider={browserProvider(mobileApi)} initialCode={initialCode} /></React.StrictMode>);

if (import.meta.env.PROD && "serviceWorker" in navigator) {
  void navigator.serviceWorker.register("/mobile/sw.js", { scope: "/mobile/" }).catch(() => {
    // Storage restrictions must not prevent online use.
  });
}
