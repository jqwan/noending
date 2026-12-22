import { useEffect, useRef, useState } from "react";
import { api } from "../../api";
import { DetailFields, DetailLoading, DetailSection } from "../../components/DetailSection";
import { Field } from "../../components/common";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import { showToast } from "../../components/Toast";
import { AGENT_TOOL_LABELS, type PackageDetail, type PackageEntry } from "../../types";
import { desktopAuthorization } from "../agent-tools/agentToolsCache";
import { packageDetailCache, setPackageCatalogCache } from "./packageDetailCache";
import { entryState } from "./packagePresentation";

export function isOfficial(entry: PackageEntry) {
  return entry.origin === "noending_managed" && entry.id === "noending.official/" + entry.agent;
}

type Props = {
  entry: PackageEntry;
  onChange: () => Promise<unknown>;
  onOpen?: () => void;
  detail?: PackageDetail;
};

export default function OfficialPlugin({ entry, onChange, onOpen, detail }: Props) {
  const [snapshot, setSnapshot] = useState(detail);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState("");
  const [checked, setChecked] = useState(false);
  const request = useRef(0);
  useEffect(() => {
    const seq = ++request.current;
    setSnapshot(detail);
    setError("");
    if (!detail) void api.getPackageDetail(entry.id).then(value => {
      if (seq !== request.current) return;
      if (value) setSnapshot(value);
      else setError("未找到插件，请刷新后重试。");
    }, e => { if (seq === request.current) setError(String(e)); });
    return () => { ++request.current; };
  }, [entry, detail]);
  const latest = snapshot?.entry.id === entry.id ? snapshot : undefined;
  const status = latest?.official;
  const enabled = entryState(latest?.entry ?? entry) === "enabled";
  const run = async (action: "check" | "repair" | "toggle") => {
    if (busy) return;
    const seq = ++request.current;
    setError("");
    setBusy(action);
    setChecked(false);
    try {
      if (action !== "check") {
        const fn = action === "repair" ? api.repairOfficialPackage : enabled ? api.disablePackage : api.enablePackage;
        const result = await fn(entry.id, (latest?.entry ?? entry).revision);
        packageDetailCache.delete(entry.id);
        setPackageCatalogCache(null);
        if (entry.agent) void desktopAuthorization.refresh(entry.agent);
        showToast(result.message);
      }
      const next = await api.getPackageDetail(entry.id);
      if (seq !== request.current) return;
      if (!next) throw new Error("未找到当前插件，请刷新后重试。");
      setSnapshot(next);
      packageDetailCache.set(entry.id,next);
      setChecked(true);
      if (action !== "check") await onChange();
    } catch (e) {
      if (seq === request.current) setError(String(e));
    } finally {
      setBusy("");
    }
  };

  return <DetailSection sectionId="official-plugin" label="NoEnding 官方插件"
    title={<><Icon name="puzzle" />NoEnding 官方插件</>}
    status={<span className={enabled ? "badge accent" : "badge"}>{enabled ? "已启用" : "已停用"}</span>}>
    <div className="official-plugin">
      <div className="official-toolbar">
        <span className="small muted">{entry.agent && AGENT_TOOL_LABELS[entry.agent]} · v{entry.version}</span>
        {onOpen && <button type="button" className="link" onClick={onOpen}>插件详情</button>}
      </div>
      {error && <Notice role="alert">{error}</Notice>}
      {latest?.entry.error && <Notice role="alert">{latest.entry.error}</Notice>}
      {!latest && !error && <DetailLoading>正在检查组件…</DetailLoading>}
      {status && <DetailFields>
        <Field label="Skill">{status.skill ? enabled ? "协作指南 · 按需读取" : "协作指南 · 已暂停" : "缺失或版本不符"}</Field>
        <Field label="MCP">{!status.mcp ? "需要修复" : !enabled ? "已暂停" : status.connected ? "桌面已连接" : status.desktop ? "等待宿主连接" : status.hook ? "内嵌会话接口" : "等待宿主支持"}</Field>
        <Field label="Hook">{!status.hook ? "此工具不使用终端钩子" : enabled ? status.hook + " · 启动时加载" : "仅保留身份与状态核验"}</Field>
        <Field label="CLI">{status.cli ? "ne · 已绑定当前工作区" : "入口需要修复"}</Field>
      </DetailFields>}
      <div className="official-toolbar">
        <button className="btn small" disabled={!!busy} onClick={() => void run("check")}>{busy==="check" ? "检查中…" : "检查更新"}</button>
        <button className="btn small" disabled={!!busy} onClick={() => void run("repair")}>{busy==="repair" ? "修复中…" : "修复"}</button>
        <button className={"btn small"+(enabled ? "" : " primary")} disabled={!!busy} onClick={() => void run("toggle")}>{enabled ? "停用" : "启用"}</button>
      </div>
      <p className="small muted" role="status">{checked && status?.current ? "已与当前应用版本一致。" : ""}插件随 NoEnding 更新。仅影响此工作区的当前工具，停用保留已有授权、独立 CLI 和单独配置的技能。</p>
    </div>
  </DetailSection>;
}
