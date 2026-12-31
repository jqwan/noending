import SessionCollaboration from "./SessionCollaboration";
import { useMailbox } from "./useMailbox";
import { MessageFileOpen } from "./MessageMarkdown";
import { nextSessionFileRequest, sessionFilesProjectId, useSessionFiles } from "./useSessionFiles";
import { removedTargets } from "../../app/removedTargets";
import {
  Fragment,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import Icon from "../../components/Icon";
import AgentToolIcon from "../../components/AgentToolIcon";
import PageHeader from "../../layout/PageHeader";
import { DetailLayout, DetailPanelProvider } from "../../components/DetailLayout";
import { useRefreshSignal } from "../../components/common";
import { useSessionTaskWork, sessionWorkRoute } from "./SessionTaskWorkPanel";
import { SplitButton, useConversationPane } from "../../app/conversationPanes";
import ChatWork from "./ChatWork";
import { api } from "../../api";
import "./sessions.css";
import { showToast } from "../../components/Toast";

import { terminalForContinue } from "./continueDesktop";
import { terminalDestination } from "./sessionNavigation";
import { useSessionTerminals } from "./useSessionTerminals";
import { useTerminalResumeStates } from "./useTerminalResumeStates";
import { useTerminalActivitySeen } from "./useTerminalActivitySeen";
import { capsOf } from "./sessionFormats";
import { useChatSync } from "./ChatActivity";
import { reconcileEchoes, useChatTurn, type Echo } from "./useChatTurn";
import { ChatDraftProvider, QuoteSelection } from "./ChatDraft";
import { readingWindow, PAGE_SIZE } from "./readingWindow";
import ChatPreview from "./ChatPreview";
import ChatQueue from "./ChatQueue";
import ConversationRecall from "./ConversationRecall";
import HistoryComposer from "./HistoryComposer";
import SessionMessage, { messageData } from "./SessionMessage";
import SessionSubpageTabs from "./SessionSubpageTabs";
import SessionHeaderActions from "./SessionHeaderActions";
import ConversationNav, { AT_LATEST_SLACK, JumpToLatest, rowAtLine, useConversationResize } from "./ConversationNav";
import SessionSearchButton from "./SessionSearchButton";
import { sessionDisplayTitle, UNTITLED_SESSION } from "./sessionDisplay";
import { sessionDetailCache } from "./sessionDetailCache";
import { viewState } from "../../hooks/useViewState";
import { useLoadingDelay } from "../../hooks/useLoadingDelay";

import type {
  AgentTool,
  Session,
  SessionDetail,
  SessionMessageMark,
  SessionMessageWindow,
  SessionTurnSummary,
  SessionWindowMessage,
} from "../../types";
import type { Route } from "../../app/routes";

/** 从导航条跳过去时加载的窗口：比一页大，落点上下都有内容可读。 */
const JUMP_PAGE = 120;
/** 跳转时在目标上方多带多少条：把它落在视口上方三分之一处。 */
const JUMP_LEAD = 40;
/** 距顶部/底部多少像素开始加载下一页。 */
const LOAD_MORE_AT = 240;
/** 滚动停稳多久之后才去取更早的一页：滑动中位置归手势，这一帧写进去的补偿下一帧就被覆盖。 */
const SCROLL_SETTLE_MS = 160;

/** 用投影序号合并两批消息：同一序号只留一条，按序号排序——渲染顺序因此与分页到达的先后无关。 */
function mergeMessages(
  current: SessionWindowMessage[],
  incoming: SessionWindowMessage[],
): SessionWindowMessage[] {
  const byOrdinal = new Map<number, SessionWindowMessage>();
  for (const m of current) byOrdinal.set(m.ordinal, m);
  for (const m of incoming) byOrdinal.set(m.ordinal, m);
  return [...byOrdinal.values()].sort((a, b) => a.ordinal - b.ordinal);
}

/** 一轮中间回复块的展开状态：现取中 / 已取回。收起即丢弃，再展开再取。 */
type TurnExpansion =
  | { status: "loading" }
  | { status: "loaded"; messages: SessionWindowMessage[]; truncated: boolean };

/** 轮时长（秒）：起点用户消息到最终回复；两端时间戳缺一个都算不出。 */
function turnDurationSeconds(startTs: string | null, endTs: string | null): number | null {
  if (startTs === null || endTs === null) return null;
  const start = Date.parse(startTs);
  const end = Date.parse(endTs);
  if (Number.isNaN(start) || Number.isNaN(end) || end < start) return null;
  return Math.round((end - start) / 1000);
}

/** 「3 分 4 秒」式时长；小时往上只留时与分。 */
function formatDuration(totalSeconds: number): string {
  const h = Math.floor(totalSeconds / 3600);
  const m = Math.floor((totalSeconds % 3600) / 60);
  const s = totalSeconds % 60;
  if (h > 0) return m ? `${h} 时 ${m} 分` : `${h} 小时`;
  if (m > 0) return s ? `${m} 分 ${s} 秒` : `${m} 分钟`;
  return `${s} 秒`;
}

/** 块头摘要：有时长给「已工作 X」，没有就只给条数。 */
function turnLabel(turn: SessionTurnSummary, finalTs: string | null): string {
  const seconds = turnDurationSeconds(turn.boundary_ts, finalTs);
  const count = `${turn.count} 条中间回复`;
  return seconds === null ? count : `已工作 ${formatDuration(seconds)} · ${count}`;
}

/** 行相对滚动区的顶边——与视口在页面上的绝对位置无关，插入前后可直接相减。 */
function flowTop(row: HTMLElement, scroller: HTMLElement): number {
  return row.getBoundingClientRect().top - scroller.getBoundingClientRect().top;
}

/** 临时阅读位置。只记消息的身份和位置，重新打开时再验证。 */
interface ReadingPosition {
  generation: number;
  id: string;
  ordinal: number;
  turnEnd?: number;
  offset: number;
  tail: number;
  fresh: boolean;
}

/** 翻页时用 data-seq 认出同一行，恢复相对滚动区的偏移。 */
interface PagingAnchor {
  sequence: number;
  top: number;
}

function captureAnchor(scroller: HTMLElement | null): PagingAnchor | null {
  if (scroller === null) return null;
  const row = rowAtLine(scroller, scroller.getBoundingClientRect().top);
  if (row === null) return null;
  return { sequence: Number(row.dataset.seq), top: flowTop(row, scroller) };
}

/**
 * 聊天和历史阅读共用消息列。初次读最新一页，返回时恢复尚未读完的位置。
 *
 * 页面走会话的骨架——用户消息 + 每轮最终回复；每轮的中间回复收成一个可展开的
 * 块（一行摘要，点了把这轮的中间消息就地插在提问与最终回复之间）。只保留附近几页，
 * 向上或向下读时按游标接续，并锚住读者停住的那一行；
 * 会话被改写时（事实代次变化）旧页不再属于同一个会话，直接回到最新。右侧的导航
 * 条给出一条到用户消息的快速通路。
 */
export default function SessionConversationView({
  sessionId,
  messageAnchor,
  initialTitle,
  initialTool,
  navigate,
}: {
  sessionId: string;
  messageAnchor?: Extract<Route, { view: "session" }>["messageAnchor"];
  initialTitle?: string;
  initialTool?: AgentTool;
  initialTotal?: number;
  navigate: (r: Route) => void;
}) {
  // 标题与 运行工具 在首帧就要位：导航方给了 initialTitle 就以它为准（看板/列表
  // 带来的当前事实）；没给（子页切换走 tabs）就同步取详情缓存——两条路都不让
  // 标题先落兜底文案再跳回来（闪）。
  const [session, setSession] = useState<Session | null>(
    () => (initialTitle ? null : sessionDetailCache.get(sessionId)?.session ?? null),
  );
  const [detail, setDetail] = useState<SessionDetail | null>(() => sessionDetailCache.get(sessionId) ?? null);
  const fileContext = useSessionFiles(sessionId, sessionFilesProjectId(detail), detail?.session.cwd);
  const work = useSessionTaskWork(sessionId);
  const pane = useConversationPane();
  const [location, setLocation] = useState<{ projectId: string; cwd: string | null; request: import("../projects/ProjectFilesPane").ProjectFileOpenRequest }>();
  const projectId = fileContext?.project.project.id;
  const cwd = fileContext?.cwd ?? null;
  const showFile = useCallback((text: string) => {
    if (projectId) setLocation({ projectId, cwd, request: { text, cwd, sequence: nextSessionFileRequest() } });
  }, [projectId, cwd]);
  const detailRequest = useRef(0);
  const appliedDetailRequest = useRef(0);
  const [messages, setMessages] = useState<SessionWindowMessage[]>([]);
  const [loaded, setLoaded] = useState(false);
  const [marks, setMarks] = useState<SessionMessageMark[]>([]);
  const [cursor, setCursor] = useState<number | null>(null);
  const [failed, setFailed] = useState(false);
  const [missingAnchor, setMissingAnchor] = useState(false);
  const showLoading = useLoadingDelay(!loaded && !failed);
  /** 头部动作簇的就地刷新信号：重跑打开即取的那次读取。 */
  const [reloadSeq, setReloadSeq] = useState(0);
  const [working, setWorking] = useState(false);
  const [atLatest, setAtLatest] = useState(true);
  const [newMessages, setNewMessages] = useState(false);
  /** 每轮的中间回复块：键是那轮最终回复的投影序号。默认收起，展开现取一轮的
   *  范围（本地库，代价小），收起即丢弃。 */
  const [expansions, setExpansions] = useState<Map<number, TurnExpansion>>(new Map());
  /** 会话尾部的投影序号：「是否已读到尾部」拿它比。 */
  const [tailOrdinal, setTailOrdinal] = useState(0);
  /** 上方还有多少条骨架消息没加载（后端精确计数，跳转后也准确）。 */
  const [remaining, setRemaining] = useState(0);
  /** 每次读到最新一页就自增：滚到底的时机挂在它上面，而不是每次 messages 变化。 */
  const [tailToken, setTailToken] = useState(0);
  /** 跳转落地后要滚到哪一条（投影序号）。 */
  const [pendingJump, setPendingJump] = useState<{ target: SessionWindowMessage; offset?: number } | null>(null);
  /** 正在为它翻页的那条用户消息：导航条上那根刻度脉冲。 */
  const [busyMark, setBusyMark] = useState<number | null>(null);

  const scrollRef = useRef<HTMLDivElement>(null);
  /** 正在取一页：同一帧内的重复滚动不能发第二次请求。 */
  const busyRef = useRef(false);
  /** 事实代次，翻页时用来判断旧页是否还属于同一个会话。 */
  const generationRef = useRef<number | null>(null);
  const cursorRef = useRef<number | null>(null);
  /** 读这一页之前读者停住的那一行：插入更早的消息后把它放回原来的位置。 */
  const anchorRef = useRef<PagingAnchor | null>(null);
  /** 已加载范围的第一条投影序号：变小才说明这一帧确实在上方插入了更早的消息。 */
  const firstOrdinalRef = useRef<number | null>(null);
  /** 滚动停稳的定时器：向上翻页要等它响，见 scheduleOlder。 */
  const settleRef = useRef<number | null>(null);
  const jumpFrameRef = useRef<number | null>(null);
  const includeIntermediates = Boolean(messageAnchor);
  const pagingOptions = useMemo(() => includeIntermediates ? { includeIntermediates: true } : {}, [includeIntermediates]);

  /** 已加载的范围一直读到了最后一条（拿尾部序号比，不拿 total 比——total 是
   *  全部消息数，remaining/分页才是骨架口径）。 */
  const reachesTail = messages.length > 0 && messages[messages.length - 1].ordinal >= tailOrdinal;

  const { terminals } = useSessionTerminals();
  const resume = useTerminalResumeStates([sessionId])[sessionId];
  const terminal = terminalForContinue(sessionId, terminals.filter(t => t.session_id === sessionId && t.live));
  const mailbox = useMailbox(terminal?.terminal_id);
  const chat = session?.id === sessionId && !session.archived_at &&
    (!!terminal || !!resume?.available && capsOf(session.agent, session.source_kind).terminal);
  const activity = chat && terminal ? terminal.activity?.state ?? "unknown" : undefined;
  const [pending, setPending] = useState<Echo[]>([]);
  const [animateAfter, setAnimateAfter] = useState<number>();
  const tail = reachesTail ? messages[messages.length - 1] : undefined;
  const inProgress = activity === "working" || activity === "waiting";
  const liveRows = useChatTurn(sessionId, chat && !includeIntermediates ? tail : undefined,
    inProgress || (activity === "unknown" && animateAfter !== undefined), atLatest, generationRef.current);
  const visible = useMemo(() => liveRows.length ? mergeMessages(messages, liveRows) : messages, [messages, liveRows]);
  const questionTime = useMemo(() => {
    for (let i = messages.length - 1; i >= 0; --i) {
      if (messages[i].role === "user") return messages[i].ts;
    }
    return null;
  }, [messages]);
  useChatSync(sessionId, pane.visible ? activity : undefined, terminal?.activity?.revision);
  useTerminalActivitySeen(pane.active && pendingJump === null && activity === "completed" && atLatest && reachesTail && tail?.role === "assistant" ? terminal : undefined);

  const followRef = useRef(true);
  useConversationResize(scrollRef, followRef, loaded && !failed);
  const followReveal = useCallback(() => {
    const node = scrollRef.current;
    if (node && followRef.current) node.scrollTop = node.scrollHeight;
  }, []);
  useLayoutEffect(() => {
    if (atLatest && (chat || pending.length)) followReveal();
  }, [pending, liveRows.length, activity, atLatest, followReveal, chat]);

  const renderedMessages = useRef(messages);
  useLayoutEffect(() => { renderedMessages.current = messages; }, [messages]);
  const submitted = (text: string) => {
    // A slow acknowledgement can arrive after the corresponding user record.
    const echo = { text, after: tailOrdinal, time: Date.now() };
    const records = renderedMessages.current;
    if (reconcileEchoes([echo], records).length) setPending(current => [...current, echo]);
    if (!reachesTail && messages.length) jumpToLatest();
    else setTailToken(token => token + 1);
  };
  const oldest = pending[0]?.time;
  useEffect(() => {
    if (oldest === undefined) return;
    const timer = window.setTimeout(() => {
      setPending(current => current.filter(p => p.time > oldest));
    }, Math.max(0, oldest + 120000 - Date.now()));
    return () => window.clearTimeout(timer);
  }, [oldest]);

  /** 序号 → 投影序号：导航条靠它把「正在读的那一行」对到用户消息刻度上。
   *  已展开的中间回复也进这张表：读者读到中间回复上时，高亮的仍是那一轮的提问。 */
  const ordinalBySeq = useMemo(() => {
    const map = new Map(visible.map((m) => [m.sequence, m.ordinal] as const));
    for (const expansion of expansions.values()) {
      if (expansion.status !== "loaded") continue;
      for (const m of expansion.messages) map.set(m.sequence, m.ordinal);
    }
    return map;
  }, [visible, expansions]);

  /** 页面内容整体替换（不触发「滚到底」）。 */
  const applyPage = useCallback((page: SessionMessageWindow) => {
    setAnimateAfter(undefined);
    if (generationRef.current !== page.generation) {
      setExpansions(new Map());
      setPending([]);
    } else {
      setPending(current => reconcileEchoes(current, page.messages));
    }
    generationRef.current = page.generation;
    cursorRef.current = page.next_before_ordinal;
    setMessages(page.messages);
    setCursor(page.next_before_ordinal);
    setTailOrdinal(page.tail_ordinal);
    setRemaining(page.remaining);
    setLoaded(true);
  }, []);

  const applyTail = useCallback((page: SessionMessageWindow) => {
    applyPage(page);
    setTailToken((token) => token + 1);
  }, [applyPage]);

  /** 回到最新一页：首次打开与「跳到最新」都走这条路。 */
  const loadTail = useCallback(async () => {
    anchorRef.current = null;
    applyTail(await api.getSessionMessages(sessionId, { ...pagingOptions, limit: PAGE_SIZE }));
  }, [sessionId, applyTail, pagingOptions]);

  /** 展开或收起一轮的中间回复块：展开现取这一轮的范围，收起即丢。
   *  插入发生在读者正点着的那行下方，视口不动。 */
  const toggleTurn = useCallback((msg: SessionWindowMessage) => {
    const turn = msg.turn;
    if (!turn) return;
    if (expansions.has(msg.ordinal)) {
      setExpansions((current) => {
        const next = new Map(current);
        next.delete(msg.ordinal);
        return next;
      });
      return;
    }
    setExpansions((current) => new Map(current).set(msg.ordinal, { status: "loading" }));
    void (async () => {
      try {
        const page = await api.getSessionTurnIntermediates(sessionId, turn.boundary_ordinal, msg.ordinal);
        setExpansions((current) => {
          // 收起跑在取数前面时不再落位：读者已经改了主意。
          if (current.get(msg.ordinal)?.status !== "loading") return current;
          const next = new Map(current);
          next.set(msg.ordinal, { status: "loaded", messages: page.messages, truncated: page.truncated });
          return next;
        });
      } catch (error) {
        console.error(error);
        showToast(String(error));
        setExpansions((current) => {
          if (current.get(msg.ordinal)?.status !== "loading") return current;
          const next = new Map(current);
          next.delete(msg.ordinal);
          return next;
        });
      }
    })();
  }, [sessionId, expansions]);

  // Preserve a place, not a transcript. An explicit search destination always
  // wins. Never restore an ordinal alone after a transcript has been rewritten.
  const readingKey = `conversation.${sessionId}.position`;
  const reading = useRef({ visible, expansions, tailOrdinal, newMessages });
  useLayoutEffect(() => { reading.current = { visible, expansions, tailOrdinal, newMessages }; });
  useLayoutEffect(() => {
    const node = scrollRef.current;
    if (!node || messageAnchor || !loaded) return;
    return () => {
      if (!node.clientHeight) return;
      viewState.delete(readingKey);
      if (followRef.current || generationRef.current === null || removedTargets.sessions.has(sessionId)) return;
      const anchor = captureAnchor(node);
      if (!anchor) return;
      const previous = reading.current;
      let row = previous.visible.find(m => m.sequence === anchor.sequence);
      let turnEnd: number | undefined;
      if (!row) {
        for (const [end, block] of previous.expansions) {
          if (block.status !== "loaded") continue;
          row = block.messages.find(m => m.sequence === anchor.sequence);
          if (row) { turnEnd = end; break; }
        }
      }
      if (row) viewState.set(readingKey, {
        generation: generationRef.current, id: row.id, ordinal: row.ordinal, turnEnd,
        offset: anchor.top, tail: previous.tailOrdinal, fresh: previous.newMessages,
      } satisfies ReadingPosition);
    };
  }, [sessionId, readingKey, messageAnchor, loaded]);

  // Directory previews are auxiliary. A failed preview query must not block
  // either the first page or incoming replies.
  const readMarks = useCallback(async () => {
    try { return await api.getSessionUserMessageMarks(sessionId); }
    catch (error) { console.error(error); return null; }
  }, [sessionId]);

  useEffect(() => {
    let live = true;
    const request = ++detailRequest.current;
    setFailed(false);
    setMissingAnchor(false);
    const readTail = () => api.getSessionMessages(sessionId, { ...pagingOptions, limit: PAGE_SIZE });
    const saved = !messageAnchor && !reloadSeq ? viewState.get(readingKey) as ReadingPosition | undefined : undefined;
    const readWindow = async (): Promise<{
      page: SessionMessageWindow;
      target?: SessionWindowMessage;
      expansion?: [number, TurnExpansion];
    }> => {
      if (messageAnchor) {
        const page = await api.getSessionMessageContext(sessionId, messageAnchor.id);
        const target = page?.messages.find(m => m.id === messageAnchor.id);
        if (page && target) return { page, target };
      } else if (saved) {
        const page = await api.getSessionMessages(sessionId, {
          beforeOrdinal: (saved.turnEnd ?? saved.ordinal) + JUMP_LEAD + 1, limit: JUMP_PAGE,
        });
        if (live && page.generation === saved.generation) {
          const matches = (m: SessionWindowMessage) => m.id === saved.id && m.ordinal === saved.ordinal;
          const target = page.messages.find(matches);
          if (target) return { page, target };
          // Intermediate rows are absent from the main window. Reopen only
          // the containing turn, even if its final reply changed while away.
          const end = page.messages.find(m => m.turn && m.turn.boundary_ordinal < saved.ordinal && saved.ordinal < m.ordinal);
          if (end?.turn) {
            try {
              const block = await api.getSessionTurnIntermediates(sessionId, end.turn.boundary_ordinal, end.ordinal);
              const inner = block.messages.find(matches);
              if (inner) return { page, target: inner, expansion: [end.ordinal, { status: "loaded", ...block }] };
            } catch (error) { console.error(error); }
          }
        }
      }
      return { page: await readTail(), target: undefined };
    };
    void Promise.all([
      api.getSessionDetail(sessionId),
      readWindow(),
      readMarks(),
    ])
      .then(([detail, { page, target, expansion }, markList]) => {
        if (!live || removedTargets.sessions.has(sessionId)) return;
        if (request >= appliedDetailRequest.current) {
          appliedDetailRequest.current = request;
          sessionDetailCache.set(sessionId, detail);
          setSession(detail.session);
          setDetail(detail);
        }
        setMarks(markList ?? []);
        if (target) {
          anchorRef.current = null;
          applyPage(page);
          if (expansion) setExpansions(new Map([expansion]));
          setPendingJump({ target, offset: saved?.offset });
          if (saved && (saved.fresh || page.tail_ordinal > saved.tail)) setNewMessages(true);
        } else {
          setMissingAnchor(Boolean(messageAnchor));
          applyTail(page);
        }
      })
      .catch((error) => {
        console.error(error);
        if (live) setFailed(true);
      });
    return () => { live = false; ++detailRequest.current; };
  }, [sessionId, messageAnchor, applyPage, applyTail, pagingOptions, readingKey, readMarks, reloadSeq]);
  // 元数据刷新不重载消息，保留分页窗口与阅读位置。
  const refreshDetails = useCallback(() => {
    const request = ++detailRequest.current;
    void api.getSessionDetail(sessionId).then(next => {
      if (request !== detailRequest.current || removedTargets.sessions.has(sessionId)) return;
      appliedDetailRequest.current = request;
      sessionDetailCache.set(sessionId, next);
      setDetail(next);
      setSession(next.session);
    }).catch(error => { console.error(error); });
  }, [sessionId]);
  useRefreshSignal(refreshDetails);
  // 头部动作簇（回收/同步）完成后的就地刷新：重走一遍打开即取。
  const reload = useCallback(() => setReloadSeq((n) => n + 1), []);

  /** 打开、重新读取、以及跳回最新，都停在最新一条上。 */
  useLayoutEffect(() => {
    const node = scrollRef.current;
    if (!node) return;
    followRef.current = true;
    node.scrollTop = node.scrollHeight;
    setAtLatest(true);
  }, [tailToken]);

  useEffect(() => { if (atLatest) setNewMessages(false); }, [atLatest]);

  /**
   * 插入或移走顶部的旧页后，把读者停住的那一行放回它原来的位置。
   *
   * 只有首页变化才需要补偿，尾部追加、按钮换字等不会动视口。
   * 补偿量取自那一行自己的坐标而不是内容
   * 高度差，插入引起的其它高度变化也污染不到它。`.conversation-scroll` 关掉了引擎的原生
   * 锚定，这里是唯一的补偿方。
   */
  useLayoutEffect(() => {
    const node = scrollRef.current;
    const anchor = anchorRef.current;
    const first = messages.length === 0 ? null : messages[0].ordinal;
    const previous = firstOrdinalRef.current;
    firstOrdinalRef.current = first;
    anchorRef.current = null;
    if (node === null || anchor === null || first === null || previous === null || first === previous) return;
    const row = node.querySelector<HTMLElement>(`[data-seq="${anchor.sequence}"]`);
    if (row === null) return;
    node.scrollTop += flowTop(row, node) - anchor.top;
  }, [messages]);

  /**
   * 跳转落地：把目标那条滚到视口上方，然后按目标行做稳定锚定。
   *
   * 一帧的 scrollToSeq 不够：全窗替换落地时 Markdown 还没渲染，目标行上方的
   * 几十行各自要继续撑高，每高一行就把目标行往下推一截。落地后等目标位置
   * 连续两帧稳定。搜索命中上方多留些空间来显示前文。
   */
  useLayoutEffect(() => {
    if (pendingJump === null) return;
    const { target } = pendingJump;
    setPendingJump(null);
    const node = scrollRef.current;
    if (node === null) return;
    const row = node.querySelector<HTMLElement>(`[data-seq="${target.sequence}"]`);
    if (!row) return;
    const matched = target.id === messageAnchor?.id;
    const margin = pendingJump.offset === undefined
      ? (matched ? Math.min(node.clientHeight / 3, 160) : 16)
      : Math.max(pendingJump.offset, -row.getBoundingClientRect().height + 1);
    const top = () => node.scrollTop + flowTop(row, node) - margin;
    let pin = top();
    node.scrollTop = pin;
    if (matched) row.focus({ preventScroll: true });
    let settled = 0;
    let frames = 0;
    const step = () => {
      jumpFrameRef.current = null;
      if (!node.contains(row)) return;
      const next = top();
      if (Math.abs(next - pin) > 0.5) {
        pin = next;
        node.scrollTop = next;
        settled = 0;
      } else {
        settled += 1;
      }
      frames += 1;
      if (settled < 2 && frames < 20) jumpFrameRef.current = requestAnimationFrame(step);
    };
    if (jumpFrameRef.current !== null) cancelAnimationFrame(jumpFrameRef.current);
    jumpFrameRef.current = requestAnimationFrame(step);
  }, [messages, pendingJump, messageAnchor]);

  // Keep a visible intermediate pinned by its containing final reply.
  const mergePage = useCallback((rows: SessionWindowMessage[], keep: "earlier" | "later",
    remainingCount: number, next: number | null, follow = false) => {
    const anchor = follow ? null : captureAnchor(scrollRef.current);
    let pin = anchor && reading.current.visible.find(m => m.sequence === anchor.sequence)?.ordinal;
    if (anchor && !pin) for (const [end, block] of reading.current.expansions) {
      if (block.status === "loaded" && block.messages.some(m => m.sequence === anchor.sequence)) {
        pin = end;
        break;
      }
    }
    const page = readingWindow(rows, keep, remainingCount, next, pin ?? undefined);
    anchorRef.current = anchor;
    cursorRef.current = page.cursor;
    setMessages(page.rows);
    setCursor(page.cursor);
    setRemaining(page.remaining);
    if (page.rows !== rows) {
      const kept = new Set(page.rows.map(m => m.ordinal));
      setExpansions(current => current.size ? new Map([...current].filter(([id]) => kept.has(id))) : current);
    }
  }, []);

  /** 滚动停稳之后再去取更早的一页（读者点按钮是明确动作，那个直接调 loadOlder）。 */
  const scheduleOlder = () => {
    if (cursorRef.current === null || remaining <= 0) return;
    if (settleRef.current !== null) window.clearTimeout(settleRef.current);
    settleRef.current = window.setTimeout(() => {
      settleRef.current = null;
      const node = scrollRef.current;
      if (node !== null && node.scrollTop <= LOAD_MORE_AT) void loadOlder();
    }, SCROLL_SETTLE_MS);
  };

  useEffect(() => () => {
    if (settleRef.current !== null) window.clearTimeout(settleRef.current);
    if (jumpFrameRef.current !== null) cancelAnimationFrame(jumpFrameRef.current);
  }, []);

  const loadOlder = async () => {
    const before = cursorRef.current;
    if (before === null || busyRef.current) return;
    busyRef.current = true;
    setWorking(true);
    try {
      const page = await api.getSessionMessages(sessionId, { ...pagingOptions, beforeOrdinal: before, limit: PAGE_SIZE });
      if (page.generation !== generationRef.current) {
        showToast("会话已更新，已回到最新");
        await loadTail();
        return;
      }
      mergePage(mergeMessages(renderedMessages.current, page.messages), "earlier", page.remaining, page.next_before_ordinal);
    } catch (error) {
      console.error(error);
      showToast(String(error));
    } finally {
      busyRef.current = false;
      setWorking(false);
    }
  };

  /** 向下的续读：跳进中段之后，往下读还要能接上更新的消息。 */
  const loadNewer = async () => {
    const last = messages[messages.length - 1];
    if (!last || busyRef.current || reachesTail) return;
    busyRef.current = true;
    setWorking(true);
    try {
      const page = await api.getSessionMessages(sessionId, { ...pagingOptions, afterOrdinal: last.ordinal, limit: PAGE_SIZE });
      if (page.generation !== generationRef.current) {
        showToast("会话已更新，已回到最新");
        await loadTail();
        return;
      }
      mergePage(mergeMessages(renderedMessages.current, page.messages), "later", remaining, cursorRef.current);
      setTailOrdinal(page.tail_ordinal);
    } catch (error) {
      console.error(error);
      showToast(String(error));
    } finally {
      busyRef.current = false;
      setWorking(false);
    }
  };

  /** 导航条跳转：已加载的直接滚过去，没加载的先取一段以它为中心的窗口。 */
  const jumpToMark = async (ordinal: number) => {
    if (busyRef.current) return;
    const loaded = messages.find((m) => m.ordinal === ordinal);
    if (loaded) {
      scrollToSeq(scrollRef.current, loaded.sequence, 16);
      return;
    }
    busyRef.current = true;
    setWorking(true);
    setBusyMark(ordinal);
    try {
      const page = await api.getSessionMessages(sessionId, {
        ...pagingOptions,
        beforeOrdinal: ordinal + JUMP_LEAD + 1,
        limit: JUMP_PAGE,
      });
      if (page.generation !== generationRef.current) {
        showToast("会话已更新，已回到最新");
        await loadTail();
        return;
      }
      // 整窗替换：新首页完全可能是更早的序号，这里不留下会让锚点误判的旧锚。
      anchorRef.current = null;
      applyPage(page);
      const target = page.messages.find(m => m.ordinal === ordinal);
      if (target) setPendingJump({ target });
    } catch (error) {
      console.error(error);
      showToast(String(error));
    } finally {
      busyRef.current = false;
      setWorking(false);
      setBusyMark(null);
    }
  };

  /** 「在最新处」的判定：贴着底，且已加载范围读到了尾部。 */
  const atLatestNow = useCallback(() => {
    const node = scrollRef.current;
    if (node === null) return false;
    const toBottom = node.scrollHeight - node.scrollTop - node.clientHeight;
    return toBottom <= AT_LATEST_SLACK && reachesTail;
  }, [reachesTail]);

  // Metadata-only sync must leave the reading window alone. On new turns, merge
  // the visible tail (the former final reply may now be an intermediate one).
  const lastSync = useRef<string>();
  useEffect(() => {
    if (!loaded || working || session?.id !== sessionId) return;
    const stamp = [sessionId, session.fact_generation, session.latest_message_seq, session.source_tail_hash].join(":");
    if (!lastSync.current || lastSync.current === stamp) {
      lastSync.current = stamp;
      return;
    }
    let active = true;
    void Promise.all([
      api.getSessionMessages(sessionId, { ...pagingOptions, limit: PAGE_SIZE }),
      readMarks(),
    ]).then(([page, nextMarks]) => {
      if (!active) return;
      lastSync.current = stamp;
      if (nextMarks || generationRef.current !== page.generation) setMarks(nextMarks ?? []);
      const follow = !messages.length || atLatestNow();
      if (!follow && page.tail_ordinal > tailOrdinal) setNewMessages(true);
      const newest = page.messages[page.messages.length - 1];
      const reveal = chat && follow && !document.hidden && generationRef.current === page.generation &&
        newest?.role === "assistant" && newest.ordinal > tailOrdinal ? tailOrdinal : undefined;
      const first = page.messages[0]?.ordinal;
      const last = messages[messages.length - 1]?.ordinal;
      if (generationRef.current !== page.generation) {
        applyTail(page);
        return;
      }
      if (first === undefined || last === undefined || first > last + 1) {
        if (follow) { applyTail(page); setAnimateAfter(reveal); }
        else { setTailOrdinal(page.tail_ordinal); setAtLatest(false); }
        return;
      }
      setAnimateAfter(reveal);
      setTailOrdinal(page.tail_ordinal);
      setPending(current => reconcileEchoes(current, page.messages));
      const cutoff = page.messages[0].turn?.boundary_ordinal;
      const previous = renderedMessages.current.filter(m => cutoff === undefined ? m.ordinal < first : m.ordinal <= cutoff);
      mergePage(mergeMessages(previous, page.messages), "later", previous.length ? remaining : page.remaining,
        previous.length ? cursorRef.current : page.next_before_ordinal, follow);
      if (follow) setTailToken(token => token + 1);
    }).catch(error => { if (active) console.error(error); });
    return () => { active = false; };
  }, [loaded, working, sessionId, session, messages, pagingOptions, atLatestNow, applyTail, chat, tailOrdinal, readMarks, mergePage, remaining]);

  /** 展开/收起会就地改变内容高度：跟一次「在最新处」的判定，否则展开最尾的
   *  一轮后，跳到最新按钮的出现与否要等下一次滚动才对。首屏数据未到时跳过
   *  （空列表判定必为假，会把按钮闪出来）。 */
  useLayoutEffect(() => {
    if (messages.length === 0) return;
    followRef.current = atLatestNow();
    setAtLatest(followRef.current);
  }, [expansions, atLatestNow, messages.length]);

  // 右栏展开或调宽会改变消息换行，重新判断是否仍在最新处。
  useEffect(() => {
    const node = scrollRef.current;
    if (!node || messages.length === 0 || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(() => {
      if (!node.clientHeight) return;
      followRef.current = atLatestNow();
      setAtLatest(followRef.current);
    });
    observer.observe(node);
    return () => observer.disconnect();
  }, [atLatestNow, messages.length]);

  const onScroll = () => {
    const node = scrollRef.current;
    if (!node || !node.clientHeight) return;
    followRef.current = atLatestNow();
    setAtLatest(followRef.current);
    // 向下续读是往下方追加，不会挪动读者正看的内容，立刻取没有风险。
    const toBottom = node.scrollHeight - node.scrollTop - node.clientHeight;
    if (toBottom <= LOAD_MORE_AT && !reachesTail) void loadNewer();
    if (node.scrollTop <= LOAD_MORE_AT) scheduleOlder();
  };

  /** 「跳到最新」：没读到尾部就重载尾部窗口，否则滚到底。 */
  const jumpToLatest = () => {
    if (!reachesTail) {
      void loadTail().catch((error) => {
        console.error(error);
        showToast(String(error));
      });
      return;
    }
    const node = scrollRef.current;
    if (!node) return;
    const far = node.scrollHeight - node.scrollTop > 3 * node.clientHeight;
    const direct = far || window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
    node.scrollTo({ top: node.scrollHeight, behavior: direct ? "auto" : "smooth" });
  };

  const currentAgent = session?.agent ?? initialTool;
  const [choice, setChoice] = useState<{ id: string; value: import("../../types").AgentRuntimeOverrides }>();
  const resumeRuntime = !terminal && choice?.id === sessionId ? choice.value : undefined;
  useEffect(() => { setChoice(undefined); }, [sessionId, terminal?.terminal_id]);
  const cachedDetail = sessionDetailCache.get(sessionId);
  const rawTitle = session ? sessionDisplayTitle(session.title) : initialTitle;
  const displayTitle = rawTitle
    ? (rawTitle === UNTITLED_SESSION ? "未命名会话" : rawTitle)
    : "";

  if (failed) {
    return (
      <div className="main narrow" role="status">
        <PageHeader
          title={displayTitle} icon={currentAgent ? <AgentToolIcon agent={currentAgent} size={18} /> : <Icon name="chat" />}
          navigation={<SessionSubpageTabs sessionId={sessionId} title={displayTitle} agent={currentAgent ?? undefined} entry="conversation" navigate={navigate} />}
          actions={<><SplitButton /><SessionSearchButton shortcut key={sessionId} sessionId={sessionId} navigate={navigate} /></>}
        />
        <div className="empty">
          读不到这个会话的消息。
          <div><button type="button" className="btn small" onClick={reload}>重试</button></div>
        </div>
      </div>
    );
  }

  return (
    <DetailPanelProvider sessionId={sessionId} kind="terminal" forceDrawer={pane.split} fileContext={fileContext}
      fileRequest={location && location.projectId === projectId && location.cwd === cwd ? location.request : null}><div className="main fill detail-page">
      <PageHeader
        title={displayTitle} icon={currentAgent ? <AgentToolIcon agent={currentAgent} size={18} /> : <Icon name="chat" />}
        navigation={<SessionSubpageTabs resumeRuntime={resumeRuntime}
              sessionId={sessionId}
              title={displayTitle}
              entry="conversation"
              agent={currentAgent ?? undefined}
              sourceKind={cachedDetail?.session.source_kind}
              archived={!!cachedDetail?.session.archived_at}
              navigate={navigate}
            />}
        actions={(
          <>
            <SplitButton />
            <SessionSearchButton shortcut key={sessionId} sessionId={sessionId} navigate={navigate} />
            {currentAgent && (
              <SessionHeaderActions key={`actions:${sessionId}`}
                sessionId={sessionId} projectId={sessionFilesProjectId(cachedDetail)} navigate={cachedDetail ? navigate : undefined}
                cwdExists={cachedDetail?.workspace_path?.exists} live={!!terminal}
                agent={currentAgent}
                sourceKind={cachedDetail?.session.source_kind}
                title={session?.title ?? ""}
                canRename={detail?.session.id === sessionId && detail.can_rename}
                archived={!!cachedDetail?.session.archived_at}
                onChanged={reload}
              />
            )}
          </>
        )}
      />

      <DetailLayout mainClassName="detail-main-conversation" panel={detail?.session.id === sessionId
        ? <SessionCollaboration sessionId={sessionId} terminalId={terminal?.terminal_id}
            notification={mailbox.notification?.session_id === sessionId ? mailbox.notification : null}
            refresh={mailbox.refresh} error={mailbox.error} navigate={navigate} work={work}
            readOnly={!!detail.session.archived_at} schedules={capsOf(detail.session.agent, detail.session.source_kind).terminal} />
        : <p className="detail-empty" role="status">正在读取会话信息…</p>}>
      <ChatDraftProvider enabled={chat}>
      {missingAnchor && <p className="conversation-missing small muted" role="status">这条历史消息已移除或变更，已显示最新消息。</p>}
      <MessageFileOpen.Provider value={projectId ? showFile : null}>
      <ConversationRecall sessionId={sessionId} generation={generationRef.current} anchor={messageAnchor} navigate={navigate}>
        <div className="conversation-scroll" ref={scrollRef} tabIndex={0} aria-label={chat ? "会话聊天" : "会话历史"} onScroll={onScroll}>
          {cursor !== null && remaining > 0 && (
            <div className="conversation-more">
              <button className="btn small ghost" disabled={working} onClick={() => void loadOlder()}>
                {working ? "正在加载…" : `加载更早的消息（还有 ${remaining} 条）`}
              </button>
            </div>
          )}
          {!loaded ? (
            showLoading ? (
              <div className="small muted" style={{ margin: "40px auto", textAlign: "center" }} role="status">
                正在读取消息…
              </div>
            ) : null
          ) : !messages.length && chat ? (
            !pending.length && <div className="chat-empty muted">发送消息，继续这段对话</div>
          ) : messages.length === 0 ? (
            <div className="empty">
              还没有同步消息。
              <div className="small" style={{ marginTop: 4 }}>
                这个会话的来源里没有可读的 user / assistant 消息。
              </div>
            </div>
          ) : (
            visible.map((m, index) => (
              <Fragment key={m.id}>
                {m.turn && (m !== tail || liveRows.length === 0) && (
                  <TurnBlock
                    turn={m.turn}
                    finalTs={m.ts}
                    expansion={expansions.get(m.ordinal)}
                    agent={session?.agent ?? null}
                    onToggle={() => toggleTurn(m)}
                  />
                )}
                <SessionMessage msg={messageData(m, session?.agent ?? null)} ordinal={m.ordinal} previousTs={visible[index - 1]?.ts} highlighted={m.id === messageAnchor?.id}
                  chat={chat} animate={chat && session?.agent !== "pi" && animateAfter !== undefined && m.ordinal > animateAfter} />
              </Fragment>
            ))
          )}
          {chat && (!messages.length || reachesTail) && pending.map(p => (
            <div className="event is-user chat-pending" key={p.time}>
              <div className="head">已提交 · 等待同步</div><div className="body">{p.text}</div>
            </div>
          ))}
          {chat && terminal?.agent === "pi" && <ChatPreview sessionId={sessionId} terminal={terminal} tail={tail}
            show={pane.visible && loaded && (!messages.length || reachesTail)} onGrowth={followReveal} />}
          {messages.length > 0 && !reachesTail && (
            <div className="conversation-more">
              <button type="button" className="btn small ghost" disabled={working} onClick={() => void loadNewer()}>
                {working ? "正在加载…" : "加载更新的消息"}
              </button>
            </div>
          )}
        </div>
        {chat && <QuoteSelection scroller={scrollRef} />}
        {marks.length > 0 && (
          <ConversationNav
            scrollerRef={scrollRef}
            reachesTail={reachesTail}
            marks={marks}
            ordinalBySeq={ordinalBySeq}
            busyMark={busyMark}
            onJump={(ordinal) => void jumpToMark(ordinal)}
          />
        )}
        {!atLatest && <JumpToLatest fresh={newMessages} onClick={jumpToLatest} />}
      </ConversationRecall>
      </MessageFileOpen.Provider>
      {chat && <ChatWork rows={work.rows} open={(task, item) => navigate(sessionWorkRoute(task, item))}
        terminal={terminal ?? undefined}
        local={projectId && fileContext ? { ...fileContext, show: rootId =>
          setLocation({ projectId, cwd, request: { rootId, changes: true } }) } : undefined} />}
      {chat && <ChatQueue key={sessionId} sessionId={sessionId} commands={session} terminal={terminal ?? undefined} onSubmitted={submitted}>
        <HistoryComposer mailbox={mailbox} session={session} onSubmitted={submitted}
        activity={terminal ? { terminal, since: reachesTail && !pending.length ? questionTime : null,
          open: () => navigate(terminalDestination(terminal)) } : undefined}
        choice={resumeRuntime} onChoose={value => setChoice({ id: sessionId, value })} />
      </ChatQueue>}
      </ChatDraftProvider>
      </DetailLayout>
    </div></DetailPanelProvider>
  );
}

/** 把某条消息滚到视口顶部（留一点余量）。 */
function scrollToSeq(node: HTMLDivElement | null, seq: number, margin: number) {
  const row = node?.querySelector<HTMLElement>(`[data-seq="${seq}"]`);
  if (!node || !row) return;
  node.scrollTop += flowTop(row, node) - margin;
}

export function TurnToggle({ turn, finalTs, open, onToggle }: {
  turn: SessionTurnSummary; finalTs: string | null; open: boolean; onToggle: () => void;
}) {
  return (
      <button
        type="button"
        className={`turn-toggle${open ? " open" : ""}`}
        aria-expanded={open}
        title={open ? "收起回复" : "展开回复"}
        onClick={onToggle}
      >
        <Icon name="chevronRight" />
        <span>{turnLabel(turn, finalTs)}</span>
      </button>
  );
}

/**
 * 一轮的中间回复块：默认收起，一行摘要当门（工作了多久、多少条）；展开后把这
 * 轮的全部中间消息缩进插在提问与最终回复之间。展开状态由父级的 expansions
 * 掌管——导航条的高亮、翻页锚定都只认 [data-seq] 行，中间消息也就是普通行。
 */
function TurnBlock({ turn, finalTs, expansion, agent, onToggle }: {
  turn: SessionTurnSummary;
  /** 那轮最终回复的时间戳：块头的时长算到它为止。 */
  finalTs: string | null;
  expansion: TurnExpansion | undefined;
  agent: AgentTool | null;
  onToggle: () => void;
}) {
  const open = expansion !== undefined;
  return (
    <div className="turn-block">
      <TurnToggle turn={turn} finalTs={finalTs} open={open} onToggle={onToggle} />
      {expansion?.status === "loaded" && (
        <div className="turn-body">
          {expansion.messages.map((m) => (
            <SessionMessage key={m.sequence} msg={messageData(m, agent)} ordinal={m.ordinal} previousTs={m.ts} />
          ))}
          {expansion.truncated && (
            <div className="turn-truncated muted small">
              中间回复过多，只显示了前 {expansion.messages.length} 条。
            </div>
          )}
        </div>
      )}
    </div>
  );
}
