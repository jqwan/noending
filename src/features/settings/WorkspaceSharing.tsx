import { useEffect, useState } from "react";
import { api } from "../../api";
import type { WorkspaceCard, WorkspaceLink, WorkspaceLinkEdit } from "../../types";
import { Modal } from "../../components/common";
import { DetailList, DetailListRow, DetailLoading } from "../../components/DetailSection";
import DialogActions from "../../components/DialogActions";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import { sessionDisplayTitle } from "../sessions/sessionDisplay";

function SessionRow({ card, children }: { card: WorkspaceCard; children?: React.ReactNode }) {
  const title = sessionDisplayTitle(card.title);
  return <DetailListRow icon={<Icon name="chat" />} title={<bdi>{title}</bdi>}
    titleHint={[title, card.project, card.id].filter(Boolean).join("\n")}
    description={<bdi>{card.project ? `${card.project} · ` : ""}{card.id.slice(0, 8)}</bdi>} actions={children} />;
}

function Candidates({ link, choose }: { link: WorkspaceLink; choose: (card: WorkspaceCard) => void }) {
  const [query, setQuery] = useState("");
  const [attempt, setAttempt] = useState(0);
  const [error, setError] = useState("");
  const [cards, setCards] = useState<WorkspaceCard[] | null>(null);
  useEffect(() => {
    let current = true;
    const timer = window.setTimeout(async () => {
      try {
        const result = await api.workspaceLinkCandidates(query.trim());
        if (current) { setCards(result); setError(""); }
      } catch (reason) {
        if (current) setError(String(reason));
      }
    }, query ? 200 : 0);
    return () => { current = false; window.clearTimeout(timer); };
  }, [query, attempt]);
  const available = cards?.filter(card => !link.shared.some(item => item.id === card.id));
  return <>
    <input type="search" aria-label="搜索本机会话" placeholder="搜索会话名称、项目名或 ID" value={query}
      onChange={event => { setQuery(event.target.value); setCards(null); setError(""); }} />
    {error ? <Notice>{error} <button className="btn small" onClick={() => { setError(""); setAttempt(n => n + 1); }}>重试</button></Notice>
      : !available ? <DetailLoading>正在搜索会话…</DetailLoading>
      : available.length ? <DetailList label="可共享的本机会话" compact>
        {available.map(card => <SessionRow key={card.id} card={card}>
          <button className="btn small" aria-label={`选择 ${sessionDisplayTitle(card.title)}`} onClick={() => choose(card)}>选择</button>
        </SessionRow>)}
      </DetailList> : <p className="small muted">没有可添加的会话，试试其他关键词。</p>}
  </>;
}

type Screen = "manage" | "choose" | "revoke" | { action: "share" | "unshare"; card: WorkspaceCard };

export default function WorkspaceSharing({ link, busy, error, edit, close }: {
  link: WorkspaceLink; busy: boolean; error: string; edit: (edit: WorkspaceLinkEdit) => Promise<boolean>; close: () => void;
}) {
  const [screen, setScreen] = useState<Screen>("manage");
  const [wake, setWake] = useState(false);
  const back = () => setScreen("manage");
  const title = screen === "manage" ? "管理工作区互联" : screen === "choose" ? "选择共享会话"
    : screen === "revoke" ? "撤销工作区配对？" : screen.action === "share" ? "确认共享会话" : "停止共享会话？";
  return <Modal title={title} closeDisabled={busy} onClose={close} wide={screen === "manage" || screen === "choose"}>
    <div className="workspace-sharing">
      <strong><Icon name="desktop" /> <bdi>{link.name}</bdi></strong>
      {error && <Notice>{error}</Notice>}
      {screen === "manage" ? <>
        <div className="workspace-link-toolbar">
          <strong>本机共享的会话</strong>
          <button className="btn small" disabled={busy} onClick={() => setScreen("choose")}><Icon name="plus" />添加共享会话</button>
        </div>
        <p className="muted small">双方各自选择共享会话后，即可在会话信箱里互相写信。仅公开会话 ID、标题和项目名，不开放历史、文件或命令。</p>
        {link.shared.length ? <>
          <p className="muted small">允许来信唤醒后，收到远程信件可启动本机内嵌终端。已托管的终端沿用现有提醒规则。</p>
          <DetailList label="本机共享的会话" compact>
            {link.shared.map(card => <SessionRow key={card.id} card={card}>
              <label className="workspace-wake small"><input type="checkbox" checked={card.wake} disabled={busy}
                aria-label={`允许 ${sessionDisplayTitle(card.title)} 来信唤醒`}
                onChange={e => void edit({ type: "share", id: link.id, session: card.id, wake: e.target.checked })} />来信唤醒</label>
              <button className="btn small ghost danger" disabled={busy} aria-label={`停止共享 ${sessionDisplayTitle(card.title)}`}
                onClick={() => setScreen({ action: "unshare", card })}>停止共享</button>
            </SessionRow>)}
          </DetailList>
        </> : <p className="small muted">尚未共享本机会话。</p>}
        <strong>对方开放的会话</strong>
        {link.contacts.length ? <DetailList label="对方开放的会话" compact>
          {link.contacts.map(card => <SessionRow key={card.id} card={card} />)}
        </DetailList> : <p className="small muted">对方尚未开放会话。</p>}
        <DialogActions><button className="btn danger" disabled={busy} onClick={() => setScreen("revoke")}>撤销配对</button>
          <button className="btn" disabled={busy} onClick={close}>完成</button></DialogActions>
      </> : screen === "choose" ? <>
        <Candidates link={link} choose={card => { setWake(false); setScreen({ action: "share", card }); }} />
        <DialogActions><button className="btn" onClick={back}>返回</button></DialogActions>
      </> : screen === "revoke" ? <>
        <p>本机将立即停止与该工作区互通信箱。原配对中待投递的 {link.queued} 封信不会在重新配对后补投。</p>
        <DialogActions><button className="btn" disabled={busy} onClick={back}>取消</button>
          <button className="btn danger" disabled={busy} onClick={() => void edit({ type: "revoke", id: link.id })}>确认撤销配对</button></DialogActions>
      </> : <>
        <p>{screen.action === "share" ? "对方将看到以下信息，并能与此会话互通信箱。" : "停止后，此会话将不再与该工作区互通信箱。"}</p>
        <div className="workspace-card-preview"><bdi>{sessionDisplayTitle(screen.card.title)}</bdi>
          {screen.card.project && <bdi>{screen.card.project}</bdi>}<code>{screen.card.id}</code></div>
        {screen.action === "share" && <>
          <label className="workspace-wake"><input type="checkbox" checked={wake} disabled={busy}
            onChange={e => setWake(e.target.checked)} />允许来信唤醒本机内嵌终端</label>
          <p className="muted small">默认只收信。开启后，远程来信可启动本机会话的内嵌终端。已托管的终端仍按原规则提醒。</p>
        </>}
        <DialogActions><button className="btn" disabled={busy} onClick={back}>取消</button>
          <button className={screen.action === "share" ? "btn primary" : "btn danger"} disabled={busy} onClick={async () => {
            const session = screen.card.id;
            if (await edit(screen.action === "share" ? { type: "share", id: link.id, session, wake }
              : { type: "unshare", id: link.id, session })) back();
          }}>{screen.action === "share" ? "确认共享" : "确认停止共享"}</button></DialogActions>
      </>}
    </div>
  </Modal>;
}
