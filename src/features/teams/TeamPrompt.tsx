import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { DetailContent } from "../../components/DetailSection";
import { MD_COMPONENTS } from "../sessions/SessionMessage";

export function PromptContent({ label, text }: { label: string; text: string }) {
  return <DetailContent label={label} className="md-body agent-document-body">
    <ReactMarkdown remarkPlugins={[remarkGfm]} components={MD_COMPONENTS}>{text}</ReactMarkdown>
  </DetailContent>;
}
