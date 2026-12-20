import { useEffect, useState } from "react";
import { copyToClipboard } from "./clipboard";

export default function MailId({id,label="来信 ID"}:{id:string; label?:string}) {
  const [result, setResult] = useState("");
  const short = id.slice(0,8);
  useEffect(() => {
    if (!result) return;
    const timer = window.setTimeout(()=>setResult(""),2000);
    return ()=>window.clearTimeout(timer);
  }, [result]);
  return <button type="button" className="btn small ghost mono" aria-label={"复制完整"+label+" "+short}
    title={"复制完整"+label} onClick={async () => {
      setResult(await copyToClipboard(id) ? "已复制" : "复制失败");
    }}><span aria-live="polite">{result || short}</span></button>;
}
