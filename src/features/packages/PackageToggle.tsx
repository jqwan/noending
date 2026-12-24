import { useState } from "react";
import { showToast } from "../../components/Toast";
import { api } from "../../api";
import Icon from "../../components/Icon";
import type { PackageEntry } from "../../types";
import { desktopAuthorization } from "../agent-tools/agentToolsCache";
import { packageDetailCache, setPackageCatalogCache } from "./packageDetailCache";
import { isOfficial } from "./packagePresentation";

export function toggleScope(entry: PackageEntry) {
  return entry.capabilities.toggle ? entry.scopes.find(scope => scope.scope === "user") : undefined;
}

export async function togglePackage(entry: PackageEntry) {
  const update = toggleScope(entry)?.state === "enabled" ? api.disablePackage : api.enablePackage;
  const result = await update(entry.id, entry.revision);
  packageDetailCache.delete(entry.id);
  setPackageCatalogCache(null);
  if (isOfficial(entry) && entry.agent) void desktopAuthorization.refresh(entry.agent);
  return result;
}

export function usePackageToggle(refresh: () => Promise<void>, setError: (message: string) => void) {
  const [busy, setBusy] = useState(false);
  const toggle = async (entry: PackageEntry) => {
    if (busy) return;
    setBusy(true);
    setError("");
    try {
      const result = await togglePackage(entry);
      showToast(result.message);
      await refresh();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };
  return { busy, toggle };
}

export default function PackageToggle({ entry, disabled, onToggle, small = true }: {
  entry: PackageEntry;
  disabled: boolean;
  onToggle: () => void;
  small?: boolean;
}) {
  const scope = toggleScope(entry);
  if (!scope) return null;
  const enabled = scope.state === "enabled";
  const action = enabled ? "停用" : "启用";
  return <button type="button"
    className={`btn ghost icon-button${small ? " small" : ""} ${enabled ? "is-on" : "is-off"}`}
    aria-label={action}
    title={isOfficial(entry) ? `在当前工作区${action}` : `用户级${action}`}
    disabled={disabled}
    onClick={onToggle}
  ><Icon name="power" /></button>;
}
