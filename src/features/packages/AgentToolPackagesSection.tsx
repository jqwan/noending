import PackageToggle, { toggleScope, usePackageToggle } from "./PackageToggle";
import { DetailList, DetailListRow, DetailLoading, DetailSection } from "../../components/DetailSection";
import "./packages.css";
import Notice from "../../components/Notice";
import { useCallback, useEffect, useState } from "react";
import { api } from "../../api";
import Icon from "../../components/Icon";
import { AGENT_TOOL_LABELS, type AgentTool, type PackageEntry } from "../../types";
import { isOfficial, packageDetailRoute } from "./packagePresentation";
import { packageCatalogCache, setPackageCatalogCache } from "./packageDetailCache";

export default function AgentToolPackagesSection({ agent, navigate }: {
  agent: AgentTool;
  navigate: (route: import("../../app/routes").Route) => void;
}) {
  const [packages, setPackages] = useState<PackageEntry[] | null>(() => packageCatalogCache?.packages.filter(entry => entry.agent === agent) ?? null);
  const [error, setError] = useState("");

  const refresh = useCallback(async (signal?: AbortSignal) => {
    try {
      const inventory = await api.listPackages();
      if (signal?.aborted) return;
      setPackageCatalogCache(inventory);
      setPackages(inventory.packages.filter(entry => entry.agent === agent));
      setError("");
    } catch (e) {
      if (!signal?.aborted) setError(String(e));
    }
  }, [agent]);

  useEffect(() => {
    const controller = new AbortController();
    void refresh(controller.signal);
    return () => controller.abort();
  }, [refresh]);

  const { busy, toggle } = usePackageToggle(refresh, setError);

  return <DetailSection sectionId="packages" label="插件包" className="agent-packages detail-async-list" title={<>
      <Icon name="puzzle" />
      <span>插件包{packages !== null ? `（${packages.length}）` : ""}</span>
    </>} status={<>
      {error && <Notice role="alert" >{error}</Notice>}
    </>}>
    {packages === null ? (
      !error && <DetailLoading>正在读取插件包…</DetailLoading>
    ) : packages.length === 0 ? (
      <p className="muted small">{AGENT_TOOL_LABELS[agent]} 暂无插件包。安装与导入请前往插件包看板。</p>
    ) : (
      <DetailList label="插件包列表">
        {packages.map(entry => (
          <DetailListRow key={entry.id} icon={<Icon name="puzzle" />}
            title={entry.name} titleHint={entry.description || entry.name}
            onOpen={() => navigate(packageDetailRoute(entry))}
            meta={<>
              {isOfficial(entry) && <span className="badge">内置</span>}
              {entry.version && <span className="badge">v{entry.version}</span>}
            </>}
            actions={toggleScope(entry) && <PackageToggle entry={entry} disabled={busy} onToggle={() => void toggle(entry)} />}
          />
        ))}
      </DetailList>
    )}
  </DetailSection>;
}
