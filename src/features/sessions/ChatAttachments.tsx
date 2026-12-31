import { open } from "@tauri-apps/plugin-dialog";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react";
import { createPortal } from "react-dom";
import { Modal } from "../../components/common";
import Icon from "../../components/Icon";
import PopupMenu, { PopupMenuItem } from "../../components/PopupMenu";
import { showToast } from "../../components/Toast";
import { displayPath } from "../../pathDisplay";
import type { PanelReferences } from "../workbench/references";
import { validPath, type Attachment, type MessageDraft } from "./messageDraft";

type AddPaths = (paths: string[], kind: "file" | "folder" | "path") => void;
type CacheImage = (image: { mime: string; data_base64: string }) => Promise<string>;

export async function cacheImages(files: File[], cache: CacheImage) {
  if (files.some(file => !["image/png", "image/jpeg", "image/webp"].includes(file.type) ||
    file.size > 20 * 1024 * 1024)) throw new Error("仅支持不超过 20 MiB 的 PNG、JPEG 和 WebP 图片");
  const attachments: Attachment[] = [];
  for (const image of files) {
    const data = await new Promise<string>((resolve, reject) => {
      const reader = new FileReader();
      reader.onload = () => resolve(String(reader.result).split(",")[1]);
      reader.onabort = reader.onerror = () => reject(new Error("读取图片失败"));
      reader.readAsDataURL(image);
    });
    const path = await cache({ mime: image.type, data_base64: data });
    if (!validPath(path)) throw new Error("未能保存图片");
    attachments.push({ kind: "image", path, name: image.name || "粘贴的图片", image });
  }
  return attachments;
}

// Keep the picker and the native drag listener tied to this editor even when
// React replaces it (for example when a stopped session resumes).
export function useAttachmentInput(form: RefObject<HTMLFormElement>, addPaths?: AddPaths) {
  const current = useRef(addPaths);
  const [dragging, setDragging] = useState(false);
  const enabled = !!addPaths;
  useLayoutEffect(() => {
    current.current = addPaths;
    return () => { current.current = undefined; };
  }, [addPaths]);

  useEffect(() => {
    if (!enabled || !("__TAURI_INTERNALS__" in window)) {
      setDragging(false);
      return;
    }
    let disposed = false;
    let unlisten: (() => void) | undefined;
    async function subscribe() {
      const stop = await getCurrentWebview().onDragDropEvent(({ payload }) => {
        if (disposed || !form.current) return;
        if (payload.type === "leave") return setDragging(false);
        // Tauri reports physical pixels. Only accept hits in the conversation
        // itself, never in its sidebar, a portal or a dialog over this editor.
        const point = payload.position.toLogical(window.devicePixelRatio);
        const node = document.elementFromPoint(point.x, point.y);
        const area = form.current.closest(".detail-main-conversation");
        const over = !!node && !node.closest('[role="dialog"]') &&
          (area ? node.closest(".detail-main-conversation") === area : form.current.contains(node));
        setDragging(over && payload.type !== "drop");
        if (over && payload.type === "drop") current.current?.(payload.paths, "path");
      });
      if (disposed) stop();
      else unlisten = stop;
    }
    void subscribe().catch(() => {
      if (!disposed) showToast("拖放暂不可用，请通过附件按钮选择文件或文件夹");
    });
    return () => { disposed = true; unlisten?.(); };
  }, [enabled, form]);

  async function pick(directory: boolean) {
    try {
      const paths = await open({ title: directory ? "添加文件夹" : "添加文件", multiple: true, directory });
      if (paths?.length) current.current?.(paths, directory ? "folder" : "file");
    } catch (error) { if (current.current) showToast(String(error)); }
  }
  return { pick, dragging: enabled && dragging };
}

export function AttachmentButton({ pick, disabled }: { pick: (directory: boolean) => void; disabled: boolean }) {
  const button = useRef<HTMLButtonElement>(null);
  const [visible, setVisible] = useState(false);
  const choose = (directory: boolean) => { setVisible(false); pick(directory); };
  return <>
    <button ref={button} type="button" className="btn ghost icon-button" aria-haspopup="menu" aria-expanded={visible}
      aria-label="添加附件" title="添加文件或文件夹" disabled={disabled} onClick={() => setVisible(v => !v)}>
      <Icon name="paperclip" />
    </button>
    {visible && !disabled && <PopupMenu anchorRef={button} aria-label="添加附件" onDismiss={() => setVisible(false)}>
      <PopupMenuItem role="menuitem" onClick={() => choose(false)}><Icon name="file" />添加文件</PopupMenuItem>
      <PopupMenuItem role="menuitem" onClick={() => choose(true)}><Icon name="folder" />添加文件夹</PopupMenuItem>
      <span className="chat-attachment-note small muted">将路径随消息发送给运行工具</span>
    </PopupMenu>}
  </>;
}

function DraftImage({ file, alt }: { file: File; alt: string }) {
  const [url, setUrl] = useState("");
  useEffect(() => {
    if (!URL.createObjectURL) return;
    const src = URL.createObjectURL(file);
    setUrl(src);
    return () => URL.revokeObjectURL(src);
  }, [file]);
  return url ? <img src={url} alt={alt} draggable={false} onError={() => setUrl("")} /> : <Icon name="file" />;
}

// Keep links readable in a one-line chip. The dialog and the message use the original.
function quoteLabel(quote: string) {
  const label = quote.slice(0, 512)
    .replace(/^\s*(?:#{1,6}[ \t]+|(?:```|~~~)[^\n]*\n)/, "")
    .replace(/!?\[([^\]\n]+)\]\((?:[^()\n]|\([^()\n]*\))*(?:\)|$)/g, "$1")
    .replace(/\*\*([^*\n]+)\*\*|`([^`\n]+)`/g, "$1$2")
    .trim();
  const chars = Array.from(label || quote.slice(0, 160));
  return chars.length > 120 || quote.length > 512 ? chars.slice(0, 120).join("") + "…" : chars.join("");
}

export function DraftParts({ draft, change, panel, disabled }: {
  panel?: PanelReferences;
  draft: MessageDraft; change: (value: MessageDraft) => void; disabled: boolean;
}) {
  const { attachments, quotes } = draft;
  const parts = useRef<HTMLDivElement>(null);
  const [preview, setPreview] = useState<Attachment | string>();
  const references = panel?.items.length ?? 0;
  const previous = useRef({ quotes: 0, attachments: 0, references: 0 });
  useLayoutEffect(() => {
    const list = parts.current;
    if (list && attachments.length > previous.current.attachments) list.scrollTop = list.scrollHeight;
    else if (list && (quotes.length > previous.current.quotes || references > previous.current.references)) {
      const addedPanel = references > previous.current.references;
      const last = list.children[quotes.length + (addedPanel ? references : 0) - 1] as HTMLElement;
      list.scrollTop += last.getBoundingClientRect().top - list.getBoundingClientRect().top;
    }
    previous.current = { quotes: quotes.length, attachments: attachments.length, references };
  }, [quotes, attachments, references]);
  useLayoutEffect(() => {
    if (typeof preview === "string" && !quotes.includes(preview) && !panel?.items.some(item => item.text === preview)) {
      setPreview(undefined);
    }
  }, [preview, quotes, panel]);
  const close = () => setPreview(undefined);
  if (!quotes.length && !attachments.length && !panel?.items.length) return null;
  return <>
    <div ref={parts} className="chat-draft-parts" role="group" aria-label="随消息发送的内容">
      {quotes.map((quote, index) => <div className="chat-draft-part is-quote" key={index}>
        <button className="btn ghost small" type="button" aria-label={"查看引用 " + (index + 1)}
          title="查看引用原文" onClick={() => setPreview(quote)}>
          <Icon name="quote" /><span className="truncate">{quoteLabel(quote)}</span>
        </button>
        <button type="button" className="btn ghost icon-button small" aria-label={"移除引用 " + (index + 1)}
          title="移除引用" disabled={disabled} onClick={() => change({ ...draft, quotes: quotes.filter((_, i) => i !== index) })}>
          <Icon name="close" />
        </button>
      </div>)}
      {panel?.items.map(item => <div className="chat-draft-part is-quote" key={JSON.stringify([item.appId, item.text])}>
        <button type="button" className="btn ghost small" aria-label={"查看工作台引用 " + item.title}
          title={item.title} onClick={() => setPreview(item.text)}>
          <Icon name={item.pinned ? "pin" : "quote"} /><span className="truncate">{item.title}</span>
        </button>
        {item.appId && !item.pinned && <button type="button" className="btn ghost icon-button small"
          aria-label="固定工作台引用" title="保留这条引用，应用更新时另加一条" disabled={disabled} onClick={() => panel.pin(item)}>
          <Icon name="pin" />
        </button>}
        <button type="button" className="btn ghost icon-button small" disabled={disabled}
          title="移除工作台引用" aria-label={"移除工作台引用 " + item.title}
          onClick={() => panel.remove(item)}><Icon name="close" /></button>
      </div>)}
      {attachments.map(item => {
        const name = item.name ?? item.path.match(/[^\\/]+[\\/]*$/)?.[0] ?? item.path;
        return <div className="chat-draft-part" key={item.path}>
          <button className="btn ghost small" type="button" aria-label={(item.image ? "预览图片 " : "查看路径 ") + name}
            title={item.path} onClick={() => setPreview(item)}>
            {item.image ? <DraftImage file={item.image} alt="" /> : <Icon name={item.kind === "folder" ? "folder" : "file"} />}
            <span className="truncate">{name}</span>
          </button>
          <button type="button" className="btn ghost icon-button small" disabled={disabled}
            aria-label={"移除附件 " + name} title="移除附件" onClick={() => change({ ...draft, attachments: attachments.filter(a => a !== item) })}>
            <Icon name="close" />
          </button>
        </div>;
      })}
    </div>
    {preview && createPortal(<Modal title={typeof preview === "string" ? "引用内容" : preview.image ? "图片预览" : "附件路径"}
      onClose={close} wide={typeof preview !== "string" && !!preview.image}>
      <div className="chat-draft-preview" tabIndex={0}>
        {typeof preview === "string" ? preview : <>
          {preview.image && <DraftImage file={preview.image} alt={preview.name ?? "粘贴的图片"} />}
          <span className="muted small">{displayPath(preview.path)}</span>
        </>}
      </div>
    </Modal>, document.body)}
  </>;
}
