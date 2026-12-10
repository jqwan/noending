import { Channel, invoke } from "@tauri-apps/api/core";
import { emitTo } from "@tauri-apps/api/event";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";

type RestartRequest = { event: string; appName: string };
export type RestartChoice = "continue" | "restart" | "cancel";

let queue: RestartRequest[] = [];
const listeners = new Set<() => void>();

function updateQueue(next: RestartRequest[]) {
  queue = next;
  for (const listener of listeners) listener();
}

export const currentRestartRequest = () => queue[0] ?? null;

export function subscribeToRestartRequests(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

export async function answerRestartRequest(request: RestartRequest, choice: RestartChoice) {
  if (currentRestartRequest() !== request) return;
  await emitTo({ kind: "WebviewWindow", label: getCurrentWebviewWindow().label }, request.event, choice);
  updateQueue(queue.filter(item => item !== request));
}

export async function openDesktopSession(sessionId: string) {
  const prompts = new Channel<RestartRequest>();
  let pending: RestartRequest | undefined;
  let finished = false;
  prompts.onmessage = request => {
    if (finished || pending) return;
    pending = request;
    updateQueue([...queue, request]);
  };
  try {
    return await invoke<{ uri: string; note: string } | null>("continue_session_desktop", {
      sessionId, onRestartPrompt: prompts,
    });
  } finally {
    finished = true;
    if (pending) updateQueue(queue.filter(item => item !== pending));
  }
}
