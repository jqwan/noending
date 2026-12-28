import type { ComponentProps } from "react";
import SessionSchedules from "../schedules/SessionSchedules";
import TerminalMailbox from "./TerminalMailbox";
import SessionTaskWorkPanel, { SessionWorkPanel } from "./SessionTaskWorkPanel";

type Props = ComponentProps<typeof TerminalMailbox> & {
  boundSessionId?: string | null;
  schedules: boolean;
  work?: ComponentProps<typeof SessionWorkPanel>["data"];
};

/** Mail can learn about a rebind before the terminal snapshot confirms the task scope. */
export default function SessionCollaboration({ boundSessionId, schedules, work, ...mail }: Props) {
  const id = boundSessionId === undefined ? mail.sessionId : boundSessionId;
  return <>
    <TerminalMailbox key={`mail:${mail.sessionId ?? mail.terminalId}`} {...mail} />
    {id && schedules && !mail.readOnly && <SessionSchedules key={`schedules:${id}`} sessionId={id} />}
    {id && (work
      ? <SessionWorkPanel data={work} navigate={mail.navigate} includeLead />
      : <SessionTaskWorkPanel key={`work:${id}`} sessionId={id} navigate={mail.navigate} includeLead />)}
  </>;
}
