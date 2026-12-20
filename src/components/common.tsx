import { useEffect, useRef, useState } from "react";
import type { KeyboardEvent as ReactKeyboardEvent, ReactNode } from "react";
import Icon from "./Icon";
import { api } from "../api";
import { showToast } from "./Toast";

/**
 * Enter 是否该被当成提交。中日文输入法用 Enter 确认候选词，那一下不是提交；
 * `isComposing` 是标准字段，`keyCode === 229` 是只报旧字段的输入法的兜底。
 *
 * 参数收窄成它真正读的两个字段（而不是整个 React 事件），这样这个判定不依赖
 * 渲染环境就能直接验。输入框的回车提交都要过这一关，所以它只有这一处——
 * 前一版在八个组件里各抄了一遍。
 */
export function submitsOnEnter(e: {
  key: string;
  nativeEvent: { isComposing: boolean; keyCode: number };
}): boolean {
  return e.key === "Enter" && !e.nativeEvent.isComposing && e.nativeEvent.keyCode !== 229;
}

export function submitMessageOnEnter(e: ReactKeyboardEvent<HTMLTextAreaElement>) {
  if (e.defaultPrevented || e.shiftKey || e.ctrlKey || e.altKey || e.metaKey || !submitsOnEnter(e)) return;
  e.preventDefault();
  if (!e.repeat) e.currentTarget.form?.requestSubmit();
}

export function useRefreshSignal(cb: () => void) {
  useEffect(() => {
    const h = () => cb();
    window.addEventListener("noending:sync", h);
    return () => window.removeEventListener("noending:sync", h);
  }, [cb]);
}

export function timeAgo(iso: string | null | undefined): string {
  if (!iso) return "—";
  const t = new Date(iso).getTime();
  if (Number.isNaN(t)) return iso;
  const s = Math.floor((Date.now() - t) / 1000);
  if (s < 60) return "刚刚";
  if (s < 3600) return `${Math.floor(s / 60)} 分钟前`;
  if (s < 86400) return `${Math.floor(s / 3600)} 小时前`;
  if (s < 86400 * 30) return `${Math.floor(s / 86400)} 天前`;
  return new Date(iso).toLocaleDateString();
}

export interface ContextUpdateErrorDetails {
  code: string;
  message: string;
  operationId: string | null;
}

/** Context commands reject with a structured, privacy-safe backend failure. */
export function contextUpdateErrorDetails(err: unknown): ContextUpdateErrorDetails {
  let value: unknown = err;
  if (typeof value === "string" && value.trimStart().startsWith("{")) {
    try { value = JSON.parse(value); } catch { /* keep the original value */ }
  }
  if (typeof value === "object" && value !== null) {
    const record = value as Record<string, unknown>;
    if (typeof record.code === "string" && typeof record.message === "string") {
      return {
        code: record.code,
        message: record.message,
        operationId: typeof record.operation_id === "string" ? record.operation_id : null,
      };
    }
  }
  const text = String(err);
  if (text.includes("ConcurrencyConflict")) {
    return { code: "stale_snapshot", message: "内容已变化，请重新更新", operationId: null };
  }
  if (text.includes("AiUnavailable")) {
    return { code: "ai_unavailable", message: "未配置 运行工具（Settings → Agents）", operationId: null };
  }
  return { code: "update_failed", message: "更新失败，请重试", operationId: null };
}

export function contextUpdateErrorCopyText(error: ContextUpdateErrorDetails): string {
  return [
    error.message,
    `错误代码：${error.code}`,
    ...(error.operationId ? [`操作 ID：${error.operationId}`] : []),
  ].join("\n");
}

/**
 * 共用的确认 / 编辑 / 关系弹窗外壳。Escape 与点击背板走同一个 `onClose`，所以
 * 调用方挂在 `onClose` 上的收尾（例如 New / Resume 释放令牌）不会因键盘退出而漏掉。
 *
 * 弹窗可以叠：两个 Modal 的 keydown 监听都在 document 上，一次按键会同时命中，
 * 所以只让最上面那一个响应（自己不是最后一个 `.modal-backdrop` 时忽略）。
 */
export function Modal({ title, onClose, children, wide, actions, closeDisabled, variant }: { title: string; onClose: () => void; children: ReactNode; wide?: boolean; actions?: ReactNode; closeDisabled?: boolean; variant?: "search" }) {
  const backdropRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const previous = document.activeElement as HTMLElement | null;
    const dialog = backdropRef.current?.querySelector<HTMLElement>(".modal");
    if (!dialog?.contains(document.activeElement)) {
      (dialog?.querySelector<HTMLElement>("[data-dialog-autofocus]:not(:disabled)") ?? dialog)?.focus();
    }
    return () => { if (previous?.isConnected) previous.focus(); };
  }, []);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape" && e.key !== "Tab") return;
      const backdrops = document.querySelectorAll(".modal-backdrop:not([hidden] *)");
      const top = backdrops[backdrops.length - 1];
      if (top !== backdropRef.current) return;
      if (e.key === "Tab") {
        const focusable = Array.from(top.querySelectorAll<HTMLElement>('button:not(:disabled), input:not(:disabled), select:not(:disabled), textarea:not(:disabled), a[href], [tabindex="0"]'))
          .filter(el => !el.closest('[hidden], [aria-hidden="true"]'));
        const first = focusable[0];
        const last = focusable[focusable.length - 1];
        if (!first) { e.preventDefault(); return; }
        if (e.shiftKey && (document.activeElement === first || !focusable.includes(document.activeElement as HTMLElement))) {
          e.preventDefault(); last.focus();
        } else if (!e.shiftKey && (document.activeElement === last || !focusable.includes(document.activeElement as HTMLElement))) {
          e.preventDefault(); first.focus();
        }
        return;
      }
      e.stopPropagation();
      if (!closeDisabled && !e.isComposing && e.keyCode !== 229) onClose();
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [onClose, closeDisabled]);

  return (
    <div className={`modal-backdrop${variant === "search" ? " search-backdrop" : ""}`} ref={backdropRef}
      onMouseDown={(e) => e.target === e.currentTarget && !closeDisabled && onClose()}>
      <div className={`modal${wide ? " wide" : ""}${variant === "search" ? " search-modal" : ""}`} tabIndex={-1} role="dialog" aria-modal="true" aria-label={title}>
        <div className="modal-header">
          <h2>{title}</h2>
          <div className="modal-header-actions">
            {actions}
            <button type="button" className="btn ghost icon-button" aria-label="关闭弹窗" title="关闭" disabled={closeDisabled} onClick={onClose}><Icon name="close" /></button>
          </div>
        </div>
        {children}
      </div>
    </div>
  );
}

/** 剪贴板：Tauri webview 里 navigator.clipboard 通常可用（secure context），但
 *  无授权时会抛；退到隐藏 textarea + execCommand，最后返回 false 让调用方给出手动提示。 */
export async function copyToClipboard(text: string): Promise<boolean> {
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch (e) {
    console.error(e);
  }
  try {
    const ta = document.createElement("textarea");
    ta.value = text;
    ta.setAttribute("readonly", "");
    ta.style.position = "fixed";
    ta.style.top = "-1000px";
    ta.style.opacity = "0";
    document.body.appendChild(ta);
    ta.select();
    const ok = document.execCommand("copy");
    document.body.removeChild(ta);
    return ok;
  } catch (e) {
    console.error(e);
    return false;
  }
}

/** 打开系统文件管理器：若是目录则打开目录，若是文件则定位选中该文件。 */
export async function openPath(path: string): Promise<boolean> {
  const trimmed = path.trim();
  if (!trimmed) return false;
  try {
    await api.openPath(trimmed);
    return true;
  } catch (e) {
    console.error("无法打开路径:", trimmed, e);
    showToast(`无法打开路径：${String(e)}`);
    return false;
  }
}

/** 在系统默认浏览器打开 http(s) 链接（后端只放行 http/https）。 */
export async function openRemoteUrl(url: string): Promise<boolean> {
  const trimmed = url.trim();
  if (!trimmed) return false;
  try {
    await api.openRemoteUrl(trimmed);
    return true;
  } catch (e) {
    console.error("无法打开链接:", trimmed, e);
    showToast(`无法打开链接：${String(e)}`);
    return false;
  }
}

/** 只读属性字段，在 DetailFields 中使用。 */
export function Field({
  label,
  copyValue,
  copyTitle,
  action,
  children,
}: {
  label: string;
  copyValue?: string | null;
  copyTitle?: string;
  /** Right-aligned control on the label row (e.g. the primary toggle). */
  action?: ReactNode;
  children: ReactNode;
}) {
  const [copied, setCopied] = useState(false);

  const onCopy = async () => {
    if (!copyValue) return;
    const ok = await copyToClipboard(copyValue);
    if (ok) {
      setCopied(true);
      setTimeout(() => setCopied(false), 2000);
    }
    showToast(ok ? "已复制" : "复制失败");
  };

  return (
    <div className="detail-field">
      <dt className="detail-field-label">
        <span>{label}</span>
        {action && <span className="detail-field-action">{action}</span>}
        {copyValue && (
          <button
            type="button"
            className={`btn ghost icon-button small detail-field-copy${copied ? " copied" : ""}`}
            title={copied ? "已复制" : (copyTitle ?? `复制${label}`)}
            aria-label={copied ? "已复制" : (copyTitle ?? `复制${label}`)}
            onClick={onCopy}
          >
            <Icon name={copied ? "check" : "copy"} />
          </button>
        )}
      </dt>
      <dd className="detail-field-value">{children}</dd>
    </div>
  );
}
