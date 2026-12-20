import { useEffect, useRef, useState } from "react";
import { Modal, submitMessageOnEnter } from "../../components/common";
import CustomSelect from "../../components/CustomSelect";
import DialogActions from "../../components/DialogActions";
import AgentToolIcon from "../../components/AgentToolIcon";
import Notice from "../../components/Notice";
import { useRead } from "../../mobile/hooks";
import { MobileError, type MobileApi, type Project } from "../../mobile/contracts";
import { AGENT_TOOL_LABELS, type AgentTool } from "../../types";
import { DeviceMark, type LinkedSource } from "./linked";

type LaunchRequest = { request_id: string; agent: AgentTool; prompt: string };
type LaunchResult = { terminal_id: string };

export default function LinkedLaunch({ project, source, api, close, launched, onError }: {
  project: Project; source: LinkedSource; api: MobileApi; close: () => void;
  launched: (id: string) => void; onError: (error: unknown) => void;
}) {
  const path = "/projects/" + encodeURIComponent(project.id);
  const key = "launch:" + JSON.stringify([source.grant, project.id]);
  const drafts = source.memory.drafts;
  const [prompt, setPrompt] = useState(() => drafts.get(key) ?? "");
  const [chosen, choose] = useState<AgentTool>();
  const [pending, setPending] = useState<LaunchRequest | undefined>(() => {
    const saved = drafts.get(key + ".pending");
    return saved ? JSON.parse(saved) : undefined;
  });
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState("");
  const submitting = useRef(false);
  const active = useRef(false);
  useEffect(() => {
    active.current = true;
    return () => { active.current = false; };
  }, []);
  const { data, error } = useRead(() => api.terminalRequest!<AgentTool[]>(path + "/launch-tools"), 0, onError);
  const tools = data?.filter(tool => Object.prototype.hasOwnProperty.call(AGENT_TOOL_LABELS, tool));
  const agent = pending?.agent ?? chosen ?? tools?.[0];
  const submit = async () => {
    if (submitting.current || !agent || !api.terminalRequest || source.state !== "online") return;
    const request = pending ?? { request_id: crypto.randomUUID(), agent, prompt };
    submitting.current = true;
    setBusy(true);
    setFailure("");
    drafts.set(key + ".pending", JSON.stringify(request));
    try {
      const result = await api.terminalRequest<LaunchResult>(path + "/launch", request);
      if (!active.current) return;
      if (!result?.terminal_id) throw Error();
      drafts.delete(key);
      drafts.delete(key + ".pending");
      launched(result.terminal_id);
    } catch (e) {
      if (!active.current) return;
      if (e instanceof MobileError && e.status > 0 && !["internal_error", "delivery_uncertain", "request_interrupted", "request_running"].includes(e.code)) {
        drafts.delete(key + ".pending");
        setPending(undefined);
        setFailure(e.message);
        onError(e);
      } else {
        setPending(request);
        setFailure("无法确认启动结果。重试会使用原请求号，不会重复启动。");
      }
    } finally {
      submitting.current = false;
      if (active.current) setBusy(false);
    }
  };
  return <Modal title="新建会话" closeDisabled={busy} onClose={close}>
    <form id="linked-new" className="linked-new" onSubmit={e => { e.preventDefault(); void submit(); }}>
      <div className="row"><DeviceMark {...source} /><strong className="truncate">{project.name}</strong></div>
      <CustomSelect ariaLabel="运行工具" disabled={busy || !!pending || !tools?.length}
        value={agent ?? ""} onChange={value => choose(value as AgentTool)}
        placeholder={data ? "无可用运行工具" : "正在检查运行工具…"}
        options={(tools ?? []).map(tool => ({ value: tool, label: AGENT_TOOL_LABELS[tool], icon: <AgentToolIcon agent={tool} /> }))} />
      <textarea data-dialog-autofocus aria-label="首条消息" rows={5} placeholder="描述你想完成的任务，或直接打开终端…"
        disabled={busy || !!pending} value={prompt} onKeyDown={submitMessageOnEnter}
        onChange={e => { drafts.set(key, e.target.value); setPrompt(e.target.value); }} />
      {!!(failure || error) && <Notice>{failure || error}</Notice>}
      {pending && !busy && <button type="button" className="btn ghost small" onClick={() => {
        drafts.delete(key + ".pending"); setPending(undefined); setFailure("");
      }}>已核对会话，放弃原请求</button>}
    </form>

    <DialogActions>
      <button type="button" className="btn" disabled={busy} onClick={close}>取消</button>
      <button className="btn primary" type="submit" form="linked-new" disabled={busy || !agent}>
        {busy ? "正在启动…" : pending ? "重试原请求" : "打开终端"}
      </button>
    </DialogActions>
  </Modal>;
}
