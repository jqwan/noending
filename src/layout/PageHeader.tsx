import { createContext, useCallback, useContext, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { useConversationPane } from "../app/conversationPanes";
import { DetailPanelToggle, DetailWorkspaceHost, useDetailPanel } from "../components/DetailLayout";

type HeaderProps = {
  back?: string;
  onBack?: () => void;
  title: string;
  count?: string;
  icon?: ReactNode;
  sub?: ReactNode;
  navigation?: ReactNode;
  actions?: ReactNode;
  children?: ReactNode;
};
type HeaderModel = { owner: object; props: HeaderProps; panel: ReturnType<typeof useDetailPanel> };
const HeaderHostContext = createContext<{
  publish: (model: HeaderModel) => void;
  remove: (owner: object) => void;
} | null>(null);

/** 子页只提交当前标题栏内容，导航按钮与焦点由共同容器保留。 */
export function PageHeaderHost({ children }: { children: ReactNode }) {
  const [model, setModel] = useState<HeaderModel | null>(null);
  const remove = useCallback((owner: object) => setModel(current => current?.owner === owner ? null : current), []);
  const host = useMemo(() => ({ publish: setModel, remove }), [remove]);
  return <HeaderHostContext.Provider value={host}>
    <div className="main fill detail-page session-page-shell">
      <HeaderBar {...(model?.props ?? { title: "" })} panel={model?.panel ?? null} />
      <DetailWorkspaceHost>{children}</DetailWorkspaceHost>
    </div>
  </HeaderHostContext.Provider>;
}

/**
 * 标题图标、导航切换、业务操作与右栏开关使用独立槽位，间距和分隔由公共样式统一管理。
 * 页头：标题行（标题 + 动作区）位于内容卡片顶部的固定页头行（`layout.css`
 * 的 `.page-head`），其后依次是返回链接、副标题、children。顺序不能倒，否则吸顶落不进去。
 *
 * `data-tauri-drag-region="deep"` 让页头空白处也能拖动窗口：取 `deep` 而非裸值——
 * 裸值只认"正好点在这个元素上"，标题与按钮之间的空隙都会落空。子元素里的 button 会被
 * Tauri 判为可点元素、自动不拖。
 *
 * 标题自身反过来标 `="false"` 把它从拖动区里摘出去：标题是内容不是窗口边框，
 * 按一下不该把整个窗口带走（也顺带去掉双击标题最大化）。tauri 的 drag.js 沿
 * composed path 上溯，遇到 `="false"` 直接返回——所以标题里的图标、文字一起豁免，
 * 而两者之间的空白仍是可拖的标题栏。
 */
export default function PageHeader(props: HeaderProps) {
  const { back, onBack, title, count, icon, sub, navigation, actions, children } = props;
  const panel = useDetailPanel();
  const host = useContext(HeaderHostContext);
  const owner = useRef({}).current;
  useLayoutEffect(() => {
    host?.publish({ owner, props: { title, count, icon, navigation, actions }, panel });
  }, [host, owner, title, count, icon, navigation, actions, panel]);
  useLayoutEffect(() => () => host?.remove(owner), [host, owner]);
  return <>
    {!host && <HeaderBar {...props} panel={panel} />}
    {back && onBack && <button className="back-link" onClick={onBack}>← {back}</button>}
    {sub && <p className="page-sub">{sub}</p>}
    {children}
  </>;
}

function HeaderBar({ title, count, icon, navigation, actions, panel }: HeaderProps & { panel: ReturnType<typeof useDetailPanel> }) {
  const { split, zoomed } = useConversationPane();
  const gesture = zoomed ? "双击恢复分屏" : "双击放大，拖动交换位置";
  return (
    <div className={`page-head${panel ? " page-head-detail" : ""}`} data-tauri-drag-region="deep">
      <h1
        className="page-title"
        data-tauri-drag-region="false"
        title={split ? [title, gesture].filter(Boolean).join(" · ") : title || undefined}
      >
        {icon && <span className="page-title-icon" aria-hidden="true">{icon}</span>}
        <span className="page-title-text">{title}</span>
        {count && <span className="board-count" aria-hidden="true">{count}</span>}
      </h1>
      <div className="actions">
        {navigation && <div className="page-head-group page-head-navigation">{navigation}</div>}
        {actions && <div className="page-head-group page-head-trailing">{actions}</div>}
      </div>
      <DetailPanelToggle panel={panel} />
    </div>
  );
}
