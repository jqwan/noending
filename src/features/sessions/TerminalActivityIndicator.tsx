import type { ActivitySource } from "./terminalActivity";
import { terminalActivityLabel } from "./terminalActivity";

/** agent tool activity is separate from the terminal connection/action icon. */
export default function TerminalActivityIndicator({ terminal }: {
  terminal: ActivitySource;
}) {
  const activity = terminal.activity;
  const state = !terminal.live ? "exited"
    : (!activity || activity.state === "unknown") ? "unknown"
    : activity?.state === "working" ? "working"
    : activity?.state === "waiting" ? "waiting"
    : (activity?.state === "failed" || activity?.state === "interrupted") ? "failed" : "idle";
  const unread = state === "idle" && activity?.unread;
  const label = terminalActivityLabel(terminal);
  return <span className="terminal-activity-indicator" role="img" aria-label={label} title={label}>
    <span aria-hidden="true" className={`terminal-activity-marker is-${state}${unread ? " is-unread" : ""}`}>
      {state === "unknown" ? "?" : state === "waiting" || state === "failed" ? "!" : null}
    </span>
  </span>;
}
