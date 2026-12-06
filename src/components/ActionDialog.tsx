import { useRef, useState, type ReactNode } from "react";
import { Modal } from "./common";
import Notice from "./Notice";
type FormProps = { busy: boolean; onCancel: () => void };

export function ActionDialog({ title, wide, onClose, children }: {
  title: string; wide?: boolean; onClose: () => void;
  children: (state: FormProps & { run: (action: () => Promise<void>) => void }) => ReactNode;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const pending = useRef(false);
  const onCancel = () => { if (!pending.current) onClose(); };
  async function run(action: () => Promise<void>) {
    if (pending.current) return;
    pending.current = true;
    setBusy(true);
    setError("");
    try {
      await action();
      onClose();
    } catch (failure) {
      setError(String(failure));
    } finally {
      pending.current = false;
      setBusy(false);
    }
  }
  return <Modal title={title} wide={wide} onClose={onCancel} closeDisabled={busy}>
    {error && <Notice tone="error">{error}</Notice>}
    {children({ busy, onCancel, run })}
  </Modal>;
}

export function ReadFailure({ message, retry }: { message: string; retry: () => void }) {
  return <Notice tone="error">{message} <button type="button" className="btn small" onClick={retry}>重试读取</button></Notice>;
}
