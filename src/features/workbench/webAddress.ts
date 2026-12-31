export function canOpenPanel(url: URL) {
  if (!["http:", "https:"].includes(url.protocol) || url.username || url.password) return false;
  const host = url.hostname.replace(/\.+$/, "");
  if (url.origin === location.origin || host.endsWith(".localhost") || url.port === "0" || url.href.length > 4096)
    return false;
  if (url.port === "1420" && /^(localhost|127\..+|0\.0\.0\.0|\[::1?\])$/.test(host)) return false;
  const sensitive =
    /token|secret|password|credential|signature|api[-_]?key|(?:^|[?&])(?:code|key|sig|auth|session|jwt)$/i;
  for (const params of [url.searchParams, new URLSearchParams(url.hash.slice(1))]) {
    for (const key of params.keys()) if (sensitive.test(key)) return false;
  }
  return true;
}

export function webAddress(raw: string) {
  if (!raw) return null;
  let value = raw.trim();
  if (/^(localhost|127\.0\.0\.1|\[::1\])(:\d+)?(\/|$)/i.test(value)) value = "http://" + value;
  else if (!value.includes("://") && /^[\w-]+(\.[\w-]+)+(:\d+)?(\/|$)/.test(value)) value = "https://" + value;
  try {
    const url = new URL(value);
    if (!canOpenPanel(url)) return null;
    return url;
  } catch {
    return null;
  }
}
