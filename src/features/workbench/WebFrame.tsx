import { useLayoutEffect, useRef } from "react";

// When the native engine supports state-preserving moves, keep a small
// number of recently visited pages alive across conversation remounts.
// Never transfer a frame across sessions, registrations or different URLs.
type Movable = HTMLElement & { moveBefore?: (node: Node, before: Node | null) => void };
const parked = new Map<string, { frame: HTMLIFrameElement; timer: number }>();
export function forgetPage(id: string) {
  const entry = parked.get(id);
  if (!entry) return;
  window.clearTimeout(entry.timer);
  entry.frame.remove();
  parked.delete(id);
}

export default function WebFrame({
  id,
  title,
  url,
  reload,
  local,
  retain,
}: {
  id: string;
  title: string;
  url: string;
  reload: number;
  local: boolean;
  retain: boolean;
}) {
  const host = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const node = host.current as Movable | null;
    if (!node) return;
    const saved = parked.get(id);
    let frame: HTMLIFrameElement;
    if (saved && saved.frame.src === url && retain && !reload && node.moveBefore) {
      frame = saved.frame;
      clearTimeout(saved.timer);
      parked.delete(id);
      node.moveBefore(frame, null);
      frame.hidden = false;
    } else {
      forgetPage(id);
      frame = document.createElement("iframe");
      frame.referrerPolicy = "no-referrer";
      frame.setAttribute(
        "sandbox",
        local
          ? "allow-scripts allow-forms allow-downloads allow-same-origin"
          : "allow-scripts allow-forms allow-downloads"
      );
      frame.src = url;
      node.appendChild(frame);
    }
    frame.title = title;
    return () => {
      const body = document.body as Movable;
      if (!retain || !frame.isConnected || !body.moveBefore) {
        frame.remove();
        return;
      }
      frame.hidden = true;
      body.moveBefore(frame, null);
      forgetPage(id);
      parked.set(id, { frame, timer: window.setTimeout(() => forgetPage(id), 300000) });
      if (parked.size > 6) forgetPage(parked.keys().next().value!);
    };
  }, [id, title, url, reload, local, retain]);
  return <div ref={host} className="wb-frame" />;
}
