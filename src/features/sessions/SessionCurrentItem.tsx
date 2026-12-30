import Icon from "../../components/Icon";

export default function SessionCurrentItem({ title }: { title?: string | null }) {
  const text = title?.trim();
  return text ? <span className="session-current-item" title={text}><Icon name="tasks" /><span>{text}</span></span> : null;
}
