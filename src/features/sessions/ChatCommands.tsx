import { useEffect, useId, useLayoutEffect, useState, type KeyboardEvent, type RefObject } from "react";
import { api } from "../../api";
import Icon from "../../components/Icon";
import PopupMenu, { PopupMenuItem } from "../../components/PopupMenu";
import { entryState, isOfficial } from "../packages/packagePresentation";
import { scheduleTemplates } from "../schedules/resources";
import { locationSupportsAgent, resourceLocations } from "../skills/skillPresentation";
import type { AgentTool, Session } from "../../types";

export type CommandScope = Pick<Session, "id" | "agent" | "workspace_path_id" | "project_id">;
type Command = { title: string; detail: string; insert: string; template?: boolean };
type Query = { start: number; end: number; filter: string };

// Use the host's skill spelling. There is no common CLI command catalog.
// Only editor text is returned, never a terminal write or a schedule trigger.
function skill(agent: AgentTool, name: string, detail: string, official = false): Command[] {
  if (!/^[\w.-]+$/.test(name)) return [];
  const title = agent === "codex" ? "$" + (official ? "noending:" : "") + name
    : agent === "pi" ? "/skill:" + name
    : agent === "claude_code" || agent === "antigravity" ? "/" + name : null;
  return title ? [{ title, detail: detail || "技能", insert: title + " " }] : [];
}

const shortcutDetails: Record<string, string> = {
  "ne-idea": "记录或补充当前想法",
  "ne-task": "组织分工并跟进验收",
  "ne-recall": "找回本会话的决定和待办",
};

async function loadCommands(agent: AgentTool, project_id: string | null, workspace_path_id: string | null) {
  const results = await Promise.allSettled([
    (async () => {
      const detail = await api.getPackageDetail("noending.official/" + agent);
      if (!detail || detail.entry.agent !== agent || !isOfficial(detail.entry) ||
        detail.entry.error || entryState(detail.entry) !== "enabled") return [];
      return detail.contents.skills.flatMap(name => skill(agent, name, shortcutDetails[name] ?? "NoEnding 技能", true));
    })(),
    (async () => {
      const inventory = await api.listSkills(project_id && workspace_path_id ? { project_id, workspace_path_id } : {});
      return inventory.resources.flatMap(resource => {
        const enabled = !resource.error && resourceLocations(inventory, resource).some(loc => locationSupportsAgent(loc, agent));
        return enabled ? skill(agent, resource.name, resource.description) : [];
      });
    })(),
    (async () => (await scheduleTemplates.revalidate("catalog")).map(({ definition }) => ({
      title: definition.name, detail: definition.description, insert: definition.description, template: true,
    })))(),
  ]);
  const items = results.flatMap(r => r.status === "fulfilled" ? r.value : []);
  const unique = new Map(items.map(item => [item.insert, item]));
  return { items: [...unique.values()], failed: results.some(r => r.status === "rejected") };
}

export function useChatCommands(input: RefObject<HTMLTextAreaElement>, scope: CommandScope | undefined,
  replace: (start: number, end: number, content: string) => void) {
  const id = useId();
  const [query, setQuery] = useState<Query>();
  const [selection, setSelection] = useState(0);
  const [catalog, setCatalog] = useState<Awaited<ReturnType<typeof loadCommands>>>();
  const active = !!scope && !!query;
  const close = () => setQuery(undefined);
  const { agent, project_id, workspace_path_id } = scope ?? {};
  useEffect(() => {
    if (!active || !agent) return;
    let current = true;
    setCatalog(undefined);
    void loadCommands(agent, project_id ?? null, workspace_path_id ?? null).then(value => {
      if (current) setCatalog(value);
    });
    return () => { current = false; };
  }, [active, agent, project_id, workspace_path_id]);
  const options = query && catalog ? catalog.items.filter(item =>
    (item.title + " " + item.detail).toLowerCase().includes(query.filter)) : [];
  const selected = options[selection];
  const optionId = (index: number) => id + "-" + index;
  useLayoutEffect(() => {
    if (selected) document.getElementById(id + "-" + selection)?.scrollIntoView?.({ block: "nearest" });
  }, [selected, id, selection]);

  function search(value: string, end: number) {
    if (!scope) return;
    const token = /(?:^|\s)\/([\p{L}\p{N}_:.-]*)$/u.exec(value.slice(0, end));
    if (!token) return close();
    setQuery({ start: end - token[1].length - 1, end, filter: token[1].toLowerCase() });
    setSelection(0);
  }

  function choose(item: Command) {
    if (!active || !query || input.current?.selectionStart !== query.end) return close();
    close();
    replace(query.start, query.end, item.insert);
  }

  function keyDown(event: KeyboardEvent<HTMLTextAreaElement>) {
    if (!active || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      close();
    } else if (event.shiftKey || event.altKey || event.ctrlKey || event.metaKey) {
      close();
    } else if (event.key === "ArrowUp" || event.key === "ArrowDown") {
      event.preventDefault();
      if (options.length) setSelection((selection + (event.key === "ArrowUp" ? -1 : 1) + options.length) % options.length);
    } else if (event.key === "Enter" || (event.key === "Tab" && selected)) {
      // Enter during discovery or with no match must not submit a partial command.
      event.preventDefault();
      if (selected && !event.repeat) choose(selected);
    } else if (["ArrowLeft", "ArrowRight", "Home", "End", "Tab"].includes(event.key)) close();
  }

  return {
    search, close, keyDown,
    controls: active ? id : undefined,
    selected: active && selected ? optionId(selection) : undefined,
    menu: active && <PopupMenu role="listbox" id={id} aria-label="技能与指令模板" className="chat-commands"
      focusOnOpen={false} anchorRef={input} onDismiss={close} onMouseDown={e => e.preventDefault()}>
      <div className="popup-menu-heading"><span>技能与指令模板</span><span>回车插入 · Esc 取消</span></div>
      {options.map((item, index) => <PopupMenuItem key={item.insert} id={optionId(index)} tabIndex={-1}
        role="option" selected={selection === index}
        onClick={() => choose(item)} title={item.detail}>
        <Icon name={item.template ? "templates" : "skill"} />
        <span className="truncate">{item.title}</span>
        <span className="popup-menu-label muted small">{item.detail}</span>
      </PopupMenuItem>)}
      {!options.length && <div role="status" className="chat-attachment-note muted small">
        {!catalog ? "正在读取…" : catalog.failed ? "未能读取完整列表，重新输入 / 可重试" :
          query?.filter ? "没有匹配的技能或指令模板" : "当前没有可用的技能或指令模板"}
      </div>}
    </PopupMenu>,
  };
}
