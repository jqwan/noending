import { useId, useState, type ReactNode } from "react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { DetailListRow } from "../../components/DetailSection";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import type { RoleContent, RoleVersion } from "../../types";
import { MD_COMPONENTS } from "../sessions/SessionMessage";
import "../agents/agents.css";
import "./roles.css";

export const versionOf = ({ id, revision }: RoleVersion) => ({ id, revision });

export function FileWarnings({ failures, message }: { failures: string[]; message: string }) {
  if (!failures.length) return null;
  return <Notice tone="warning" role="status">
    {message}
    <ul>{failures.map((failure, index) => <li key={index}>{failure}</li>)}</ul>
  </Notice>;
}

export function RoleListRow({ role, meta, actions, onEdit }: {
  role: RoleContent;
  meta?: ReactNode;
  actions?: ReactNode;
  onEdit?: () => void;
}) {
  const [expanded, setExpanded] = useState(false);
  const detailId = useId();
  const canExpand = Boolean(role.prompt.trim());
  return <div className="team-role-item">
    <DetailListRow icon={<Icon name="file" />} title={role.name} meta={meta}
      description={role.description}
      onOpen={canExpand ? () => setExpanded(open => !open) : undefined}
      openLabel={role.name} disclosure={canExpand ? { expanded, controls: detailId } : undefined}
      actions={(actions || onEdit) && <>
        {actions}
        {onEdit && <button type="button" className="btn ghost icon-button small"
          aria-label={`编辑职位 ${role.name}`} title="编辑职位" onClick={onEdit}><Icon name="edit" /></button>}
      </>} />
    {canExpand && <div id={detailId} role="region" aria-label={`${role.name}提示词`}
      className="team-role-details" hidden={!expanded}>
      {expanded && <div className="md-body agent-document-body team-role-prompt">
        <ReactMarkdown remarkPlugins={[remarkGfm]} components={MD_COMPONENTS}>{role.prompt}</ReactMarkdown>
      </div>}
    </div>}
  </div>;
}
