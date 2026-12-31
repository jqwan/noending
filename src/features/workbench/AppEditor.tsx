import { useState } from "react";
import { createPortal } from "react-dom";
import { open } from "@tauri-apps/plugin-dialog";
import { ActionDialog } from "../../components/ActionDialog";
import CustomSelect from "../../components/CustomSelect";
import DialogActions from "../../components/DialogActions";
import { appNames, appIcons, stringList, webAddress, type AppKind, type ToolApp, type Write } from "./model";

const defaults: Record<AppKind, string> = {
  web: "",
  static: "",
  service: "http://127.0.0.1:{port}/",
  mcp: "ui://",
};
export default function AppEditor({
  initial,
  projectId,
  close,
  write,
}: {
  initial: Partial<ToolApp>;
  projectId?: string;
  close: () => void;
  write: Write;
}) {
  const [name, setName] = useState(initial.name ?? "");
  const [kind, setKind] = useState<AppKind>(initial.kind ?? "web");
  const [scope, setScope] = useState(initial.project_id ?? "");
  const [copy, setCopy] = useState(false);
  const [url, setUrl] = useState(initial.url || defaults[kind]);
  const [directory, setDirectory] = useState(initial.directory ?? "");
  const [command, setCommand] = useState(initial.start?.length ? JSON.stringify(initial.start) : "");
  const local = kind !== "web";
  const exec = kind === "mcp" || kind === "service";
  const edit = !!initial.id;
  async function save() {
    if (!name.trim()) throw Error("请填写应用名称");
    const app: Partial<ToolApp> = { id: initial.id, kind, name: name.trim(), project_id: scope || undefined };
    if (kind === "web") {
      const page = webAddress(url);
      if (!page) throw Error("请输入不含凭据的 HTTP 或 HTTPS 地址");
      app.url = page.href;
    }
    if (local) app.directory = directory.trim();
    if (exec) {
      let args: unknown;
      try {
        args = JSON.parse(command);
      } catch {
        throw Error("启动命令请使用 JSON 字符串数组");
      }
      if (!stringList(args) || !args[0]?.trim()) throw Error("请填写程序和参数");
      app.start = args;
      app.url = url.trim();
    }
    await write({ op: edit ? "app_update" : "app_register", app, copy: local && copy });
  }

  return createPortal(
    <ActionDialog title={edit ? "编辑应用" : "添加应用"} onClose={close}>
      {({ busy, onCancel, run }) => (
        <form
          className="wb-form"
          onSubmit={(e) => {
            e.preventDefault();
            run(save);
          }}
        >
          <div className="wb-app-config">
            <label>
              名称
              <input
                type="text"
                autoFocus
                required
                value={name}
                disabled={busy}
                maxLength={80}
                placeholder="例如，图片处理"
                onChange={(e) => setName(e.target.value)}
              />
            </label>
            <label>
              打开方式
              <CustomSelect
                disabled={busy}
                value={kind}
                ariaLabel="打开方式"
                options={(Object.keys(appNames) as AppKind[]).map((value) => ({
                  value,
                  label: appNames[value],
                  icon: appIcons[value],
                }))}
                onChange={(v) => {
                  setKind(v as AppKind);
                  setUrl(defaults[v as AppKind]);
                }}
              />
            </label>
          </div>
          {kind === "mcp" && !edit && !command && (
            <button
              type="button"
              className="btn small"
              disabled={busy}
              onClick={() => {
                setCommand(JSON.stringify(["node", "dist/live.js", "--stdio"]));
                setName(name || "Excalidraw Live");
                setUrl("ui://excalidraw-live/board.html");
              }}
            >
              填入 Excalidraw Live 配置
            </button>
          )}
          {local && (
            <label>
              应用目录
              <div className="row">
                <input
                  type="text"
                  value={directory}
                  required
                  disabled={busy}
                  placeholder="选择长期保留的应用目录"
                  onChange={(e) => setDirectory(e.target.value)}
                />
                <button
                  type="button"
                  className="btn"
                  disabled={busy}
                  onClick={async () => {
                    const dir = await open({ directory: true, multiple: false, title: "选择应用目录" });
                    if (typeof dir === "string") setDirectory(dir);
                  }}
                >
                  选择目录
                </button>
              </div>
            </label>
          )}
          {exec && (
            <label>
              启动命令（参数数组）
              <input
                type="text"
                required
                value={command}
                disabled={busy}
                spellCheck={false}
                placeholder={
                  kind === "mcp" ? '["node", "dist/live.js", "--stdio"]' : '["python3", "server.py", "{port}"]'
                }
                onChange={(e) => setCommand(e.target.value)}
              />
            </label>
          )}
          {kind !== "static" && (
            <label>
              {kind === "mcp" ? "界面资源" : "地址"}
              <input
                type="text"
                value={url}
                required
                spellCheck={false}
                disabled={busy}
                placeholder="https://"
                onChange={(e) => setUrl(e.target.value)}
              />
            </label>
          )}
          {local && (
            <small>
              {kind === "static"
                ? "选择含 index.html 的静态目录，避免包含隐私文件。"
                : kind === "service"
                  ? "用 {port} 代替动态端口。仅支持本机回环服务。"
                  : "填写 stdio 服务和它提供的 ui:// 资源。"}
              {edit ? "修改启动配置或项目范围后需重新确认。" : "保存即信任，打开时使用本机权限运行。"}
            </small>
          )}
          <div className="wb-app-options">
            {local && (
              <label className="wb-check">
                <input type="checkbox" checked={copy} disabled={busy} onChange={(e) => setCopy(e.target.checked)} />
                保存独立副本
              </label>
            )}
            {projectId && (
              <label className="wb-check">
                <input
                  type="checkbox"
                  checked={!!scope}
                  disabled={busy}
                  onChange={(e) => setScope(e.target.checked ? projectId : "")}
                />
                仅在当前项目显示
              </label>
            )}
          </div>
          {local && copy && (
            <small>复制打包目录到工作区 apps 下，不含隐藏文件。请使用相对路径引用应用文件。移除应用时保留副本。</small>
          )}
          <DialogActions>
            <button type="button" className="btn" disabled={busy} onClick={onCancel}>
              取消
            </button>
            <button className="btn primary" disabled={busy}>
              保存
            </button>
          </DialogActions>
        </form>
      )}
    </ActionDialog>,
    document.body
  );
}
