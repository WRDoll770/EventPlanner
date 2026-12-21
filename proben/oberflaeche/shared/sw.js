// Legt die Seite beim ersten Besuch ab, damit sie danach ohne Netz startet.
const CACHE = "probe-v1";

self.addEventListener("install", (event) => {
  event.waitUntil((async () => {
    const cache = await caches.open(CACHE);
    const page = await fetch("./", { cache: "reload" });
    const html = await page.clone().text();
    const files = [...html.matchAll(/["'](\.?\/?[\w./-]+\.(?:js|wasm|css))["']/g)].map((m) => m[1]);
    await cache.put("./", page);
    await cache.addAll([...new Set(files)].filter((file) => !file.endsWith("sw.js")));
    await self.skipWaiting();
  })());
});

self.addEventListener("activate", (event) => event.waitUntil(self.clients.claim()));

self.addEventListener("fetch", (event) => {
  if (event.request.method !== "GET") return;
  event.respondWith((async () => {
    const cache = await caches.open(CACHE);
    if (event.request.mode === "navigate") {
      return fetch(event.request).catch(() => cache.match("./"));
    }
    return (await cache.match(event.request)) ?? fetch(event.request);
  })());
});
