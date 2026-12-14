// Only cache the release's exact same-origin, public application shell.
// Dynamic data and all other origins are always handled by the network.
const shell = __SHELL__;
const version = "noending-mobile-" + __VERSION__;
self.addEventListener("install", event => {
  event.waitUntil(caches.open(version).then(cache => cache.addAll(shell)));
});
self.addEventListener("activate", event => {
  event.waitUntil(caches.keys().then(keys => Promise.all(keys
    .filter(key => key.startsWith("noending-mobile-") && key !== version)
    .map(key => caches.delete(key)))).then(() => self.clients.claim()));
});
self.addEventListener("fetch", event => {
  const request = event.request;
  const url = new URL(request.url);
  if (request.method !== "GET" || url.origin !== self.location.origin ||
      url.search || !shell.includes(url.pathname)) return;
  event.respondWith((async () => {
    const cached = await (await caches.open(version)).match(url.pathname);
    if (cached && url.pathname !== "/mobile/") return cached;
    if (!cached) return fetch(request);
    // An unreachable first computer may take minutes to time out.
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), 2500);
    try {
      const response = await fetch(request, { signal: controller.signal });
      return response.ok ? response : cached;
    } catch {
      return cached;
    } finally {
      clearTimeout(timer);
    }
  })());
});
