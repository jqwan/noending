import { api } from "../../api";
import { sectionExpanded, showsDetailPanel } from "../../components/detailPreferences";
import { createReadResource } from "../../hooks/readResource";
import type { SessionDetail } from "../../types";

/**
 * 跨页面共享的会话详情缓存，用于路由预加载及详情页复用。
 * 独立于视图组件定义，避免引用缓存时拖入重量级视图实现。
 */
export const sessionDetailCache = new Map<string, SessionDetail>();

export const sessionPermissionsResource = createReadResource(id => api.getSessionPermissions(id));

export function prepareSessionPermissions(sessionId: string) {
  if (!sectionExpanded("session", "session-permissions", false)
    || !showsDetailPanel("session", `session:${sessionId}`)) return;
  return sessionPermissionsResource.ensure(sessionId);
}
