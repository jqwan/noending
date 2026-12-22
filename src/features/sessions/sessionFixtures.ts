import type { Session, SessionDetail } from "../../types";

export function session(id: string, over: Partial<Session> = {}): Session {
  return {
    id,
    agent: "codex",
    root_native_session_id: `${id}-agent`,
    title: null,
    cwd: null,
    project_id: null,
    workspace_path_id: null,
    forked_from_session_id: null,
    started_at: null,
    last_activity_at: null,
    last_conversation_at: null,
    archived_at: null,
    source_kind: "codex_rollout",
    source_path: "/tmp/rollout.jsonl",
    metadata: {},
    source_file_identity: "identity",
    source_generation: 1,
    source_byte_offset: 100,
    source_last_seen_size: 100,
    source_mtime: null,
    source_prefix_hash: "",
    source_tail_hash: "",
    fact_generation: 1,
    latest_message_seq: 2,
    ...over,
  };
}

export function detail(me: Session, over: Partial<SessionDetail> = {}): SessionDetail {
  return {
    session: me,
    workspace_path: null,
    ingested_message_sequence: 0,
    processed_message_sequence: 0,
    source_status: "present",
    can_resume: true,
    forked_from: null,
    ...over,
  };
}
