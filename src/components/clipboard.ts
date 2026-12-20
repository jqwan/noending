/** 剪贴板：Tauri webview 里 navigator.clipboard 通常可用（secure context），但
 *  无授权时会抛；退到隐藏 textarea + execCommand，最后返回 false 让调用方给出手动提示。 */
export async function copyToClipboard(text: string): Promise<boolean> {
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch (e) {
    console.error(e);
  }
  try {
    const ta = document.createElement("textarea");
    ta.value = text;
    ta.setAttribute("readonly", "");
    ta.style.position = "fixed";
    ta.style.top = "-1000px";
    ta.style.opacity = "0";
    document.body.appendChild(ta);
    try {
      ta.select();
      return document.execCommand("copy");
    } finally { ta.remove(); }
  } catch (e) {
    console.error(e);
    return false;
  }
}
