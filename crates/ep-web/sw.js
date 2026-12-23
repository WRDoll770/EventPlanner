// Legt die Seite im Browser ab, damit sie ohne Netz startet. Muss JavaScript
// sein, weil der Browser hier kein WebAssembly als Einstieg annimmt.
const CACHE = "event-planner";
const PAGE = "./";
// So lange darf ein schlechtes Netz den Start aufhalten.
const PATIENCE = 4000;

// Alle Dateien der Seite tragen ihre Prüfsumme im Namen, nur die Schrift nicht.
function filesOf(html) {
  const found = html.matchAll(/["'](\.?\/?[\w./-]+\.(?:js|wasm|css))["']/g);
  return [...new Set([...found].map((match) => match[1])), "archivo.woff2"];
}

// Speichert eine Fassung der Seite erst, wenn alle ihre Dateien da sind. Bis
// dahin startet ohne Netz die vorherige.
async function keep(response) {
  const html = await response.clone().text();
  const files = filesOf(html);
  if (!files.some((file) => file.endsWith(".wasm"))) return; // nicht unsere Seite
  const cache = await caches.open(CACHE);
  for (const file of files) {
    if (!(await cache.match(file))) await cache.add(file);
  }
  await cache.put(PAGE, response);
  const wanted = new Set([PAGE, ...files].map((file) => new URL(file, self.registration.scope).href));
  for (const request of await cache.keys()) {
    if (!wanted.has(request.url)) await cache.delete(request);
  }
}

async function openPage(event) {
  try {
    const response = await fetch(event.request, { signal: AbortSignal.timeout(PATIENCE) });
    if (response.ok) {
      event.waitUntil(keep(response.clone()).catch(() => {}));
      return response;
    }
  } catch {
    // Kein Netz oder zu langsam, siehe unten.
  }
  const cache = await caches.open(CACHE);
  return (await cache.match(PAGE)) ?? fetch(event.request);
}

self.addEventListener("install", (event) => {
  event.waitUntil(fetch(PAGE, { cache: "reload" }).then(keep).then(() => self.skipWaiting()));
});

self.addEventListener("activate", (event) => event.waitUntil(self.clients.claim()));

self.addEventListener("fetch", (event) => {
  const { request } = event;
  if (request.method !== "GET" || new URL(request.url).origin !== self.location.origin) return;
  if (request.mode === "navigate") {
    // Nur die Startseite. Andere Adressen des Servers gehören nicht der App.
    if (request.url.split(/[?#]/)[0] === self.registration.scope) event.respondWith(openPage(event));
    return;
  }
  event.respondWith(caches.open(CACHE).then(async (cache) => (await cache.match(request)) ?? fetch(request)));
});

// Der Dienst des Browsers hat das Gerät geweckt. Er weiß nicht, worum es geht, und
// schickt deshalb auch keinen Text mit.
const NEWS = "chat-news";

async function showNews() {
  const all = await self.clients.matchAll({ type: "window", includeUncontrolled: true });
  // Andere Adressen des Servers, etwa ein Link zu einer Datei, melden nichts.
  const windows = all.filter((one) => one.url.split(/[?#]/)[0] === self.registration.scope);
  const shown = await self.registration.getNotifications();
  const detailed = shown.filter((one) => one.tag !== NEWS).at(-1);
  // Ist die Seite irgendwo offen, hat sie sich selbst schon genauer gemeldet. Etwas
  // zeigen muss man trotzdem jedes Mal, sonst entzieht Safari die Erlaubnis.
  if (windows.length > 0 && detailed) {
    const { title, body, tag, data } = detailed;
    return self.registration.showNotification(title, { body, tag, data, silent: true });
  }
  await self.registration.showNotification("Neue Nachricht", { tag: NEWS, data: "#/chat", renotify: true });
  if (!windows.some((one) => one.focused)) return;
  // Wer die Seite gerade ansieht, liest es dort.
  for (const one of await self.registration.getNotifications({ tag: NEWS })) one.close();
}

self.addEventListener("push", (event) => event.waitUntil(showNews()));

// Ein Klick auf eine Benachrichtigung öffnet den Chat, möglichst in einem Tab,
// der schon offen ist.
self.addEventListener("notificationclick", (event) => {
  const { notification } = event;
  notification.close();
  event.waitUntil((async () => {
    const [tab] = await self.clients.matchAll({ type: "window" });
    if (!tab) return self.clients.openWindow(new URL(notification.data, self.registration.scope));
    await tab.focus();
    tab.postMessage(notification.data);
  })());
});
