import { useEffect, useId, useLayoutEffect, useRef, useState, type ChangeEvent, type KeyboardEvent, type RefObject } from "react";
import { api } from "../../api";
import { submitMessageOnEnter } from "../../components/common";
import Icon from "../../components/Icon";
import PopupMenu, { PopupMenuItem } from "../../components/PopupMenu";
import { entryState, isOfficial } from "../packages/packagePresentation";
import { scheduleTemplates } from "../schedules/resources";
import { locationSupportsAgent, resourceLocations } from "../skills/skillPresentation";
import type { AgentTool, Session } from "../../types";
import "./chatComposer.css";

export type CommandScope = Pick<Session, "agent" | "workspace_path_id" | "project_id">;
type MenuScope = CommandScope | "templates";
type Command = { title: string; detail: string; insert: string; templateId?: string };
type Query = { value: string; start: number; end: number; filter: string };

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

async function officialSkills({ agent }: CommandScope) {
  const detail = await api.getPackageDetail("noending.official/" + agent);
  if (!detail || detail.entry.agent !== agent || !isOfficial(detail.entry) ||
    detail.entry.error || entryState(detail.entry) !== "enabled") return [];
  return detail.contents.skills.flatMap(name => skill(agent, name, shortcutDetails[name] ?? "NoEnding 技能", true));
}

async function installedSkills({ agent, project_id, workspace_path_id }: CommandScope) {
  const inventory = await api.listSkills(project_id && workspace_path_id ? { project_id, workspace_path_id } : {});
  return inventory.resources.flatMap(resource => {
    const enabled = !resource.error && resourceLocations(inventory, resource).some(loc => locationSupportsAgent(loc, agent));
    return enabled ? skill(agent, resource.name, resource.description) : [];
  });
}

async function templates(): Promise<Command[]> {
  const catalog = await scheduleTemplates.revalidate("catalog");
  return catalog.map(({ id, definition }) => ({
    title: definition.name, detail: definition.description, insert: definition.description, templateId: id,
  }));
}

async function loadCommands(scope: MenuScope) {
  const skills = scope === "templates" ? [] : [officialSkills(scope), installedSkills(scope)];
  const results = await Promise.allSettled([...skills, templates()]);
  const items: Command[] = results.flatMap(r => r.status === "fulfilled" ? r.value : []);
  const unique = new Map(items.map(item => [item.templateId ?? item.insert, item]));
  return { items: [...unique.values()], failed: results.some(r => r.status === "rejected") };
}

export function useChatCommands(scope: MenuScope | undefined, value: string, change: (text: string) => void,
  { inputRef, canInsert, onKeyDown = submitMessageOnEnter }: {
    inputRef?: RefObject<HTMLTextAreaElement>;
    canInsert?: (text: string) => boolean;
    onKeyDown?: (event: KeyboardEvent<HTMLTextAreaElement>) => void;
  } = {}) {
  const ownInput = useRef<HTMLTextAreaElement>(null);
  const input = inputRef ?? ownInput;
  const caret = useRef<number>();
  const label = scope === "templates" ? "本机指令模板" : "技能与指令模板";
  const id = useId();
  const [query, setQuery] = useState<Query>();
  const [selection, setSelection] = useState(0);
  const [catalog, setCatalog] = useState<Awaited<ReturnType<typeof loadCommands>>>();
  const active = !!scope && query?.value === value;
  const close = () => setQuery(undefined);
  const { agent, project_id, workspace_path_id } = scope && scope !== "templates" ? scope : {};
  useEffect(() => {
    setCatalog(undefined);
    if (!active) { setQuery(undefined); return; }
    let current = true;
    void loadCommands(scope).then(value => {
      if (current) setCatalog(value);
    });
    return () => { current = false; };
  }, [active, agent, project_id, workspace_path_id]);
  useLayoutEffect(() => {
    if (caret.current === undefined || !input.current) return;
    input.current.focus({ preventScroll: true });
    input.current.setSelectionRange(caret.current, caret.current);
    if (caret.current === value.length) input.current.scrollTop = input.current.scrollHeight;
    caret.current = undefined;
  });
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
    setQuery({ value, start: end - token[1].length - 1, end, filter: token[1].toLowerCase() });
    setSelection(0);
  }

  function choose(item: Command) {
    if (!active || !query || input.current?.selectionStart !== query.end || input.current.selectionEnd !== query.end) return close();
    close();
    const insert = item.insert.replace(/\r\n?/g, "\n");
    const next = value.slice(0, query.start) + insert + value.slice(query.end);
    if (canInsert && !canInsert(next)) return;
    caret.current = query.start + insert.length;
    change(next);
  }

  function keyDown(event: KeyboardEvent<HTMLTextAreaElement>) {
    if (!active || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      close();
    } else if (event.shiftKey || event.altKey || event.ctrlKey || event.metaKey) {
      if (event.key === "Enter" && !event.shiftKey) event.preventDefault();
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
    close,
    editor: {
      ref: input, value,
      "aria-controls": active ? id : undefined,
      "aria-activedescendant": active && selected ? optionId(selection) : undefined,
      "aria-autocomplete": scope ? "list" as const : undefined,
      "aria-description": active ? "上下选择，Enter 或 Tab 插入，Esc 取消" : undefined,
      onBlur: close, onMouseDown: close,
      onChange(event: ChangeEvent<HTMLTextAreaElement>) {
        const { value, selectionStart } = event.currentTarget;
        change(value);
        search(value, selectionStart);
      },
      onKeyDown(event: KeyboardEvent<HTMLTextAreaElement>) {
        keyDown(event);
        if (!event.defaultPrevented) onKeyDown(event);
      },
    },
    menu: active && <PopupMenu role="listbox" id={id} aria-label={label} className="chat-commands"
      focusOnOpen={false} anchorRef={input} onDismiss={close} onMouseDown={e => e.preventDefault()}>
      <div className="popup-menu-heading"><span>{label}</span><span>回车插入 · Esc 取消</span></div>
      {options.map((item, index) => <PopupMenuItem key={item.templateId ?? item.insert} id={optionId(index)} tabIndex={-1}
        role="option" selected={selection === index}
        onClick={() => choose(item)} title={item.detail}>
        <Icon name={item.templateId ? "templates" : "skill"} />
        <span className="truncate">{item.title}</span>
        <span className="popup-menu-label muted small">{item.detail}</span>
      </PopupMenuItem>)}
      {!options.length && <div role="status" className="chat-attachment-note muted small">
        {!catalog ? "正在读取…" : catalog.failed ? "未能读取完整列表，重新输入 / 可重试" :
          (query?.filter ? "没有匹配的" : "当前没有可用的") + (scope === "templates" ? "本机指令模板" : "技能或指令模板")}
      </div>}
    </PopupMenu>,
  };
}
