/** A remote return address must never be resolved as a local session, even
 * after revocation or if a caller no longer has access to the contact. */
export function remoteOrigin(message: { id: string; sender_session_id: string | null }) {
  if (message.id.startsWith("peer:user:")) return "远程用户";
  if (message.id.startsWith("peer:") || message.sender_session_id?.startsWith("peer:")) return "远程会话";
  return null;
}
