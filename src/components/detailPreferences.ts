import { booleanPreference, readViewPreference, viewState } from "../hooks/useViewState";

// 导航预备与实际渲染共用同一组键和默认值，保证首屏只等待可见分区。
export const drawerBreakpoint = 680;
export const detailPanelPreference = (group: string) => [
  `details.${group}.panel`, !window.matchMedia?.(`(max-width: ${drawerBreakpoint}px)`).matches, booleanPreference,
] as const;
export const detailSectionPreference = (kind: string, id: string, expanded: boolean) => [
  `details.${kind}.sections.${id}`, expanded, booleanPreference,
] as const;
export const detailFilesKey = (scope: string) => `details.${scope}.files`;

export function showsDetailPanel(group: string, scope?: string) {
  return readViewPreference(...detailPanelPreference(group))
    && (!scope || viewState.get(detailFilesKey(scope)) !== true);
}

export function sectionExpanded(kind: string, id: string, defaultExpanded = true) {
  return readViewPreference(...detailSectionPreference(kind, id, defaultExpanded));
}
