// Klicktests für Benachrichtigungen bei geschlossener Website, mit dem echten Server
// und einem nachgebauten Push-Dienst.
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { after } from "node:test";
import { READING, assertFitsPhone, button, createAccount, createProject, grant, heading, nav, openProject, scenario, serveApp, setUp, signIn } from "./browser.mjs";

/** Merkt sich, welche Geräte der Server wecken will. `answer` ist die Antwort darauf. */
async function startService() {
  const service = { woken: [], answer: [201, ""] };
  const server = createServer((request, response) => {
    service.woken.push(request.url);
    const [status, text] = service.answer;
    response.writeHead(status).end(text);
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  service.url = `http://127.0.0.1:${server.address().port}`;
  service.stop = () => {
    server.closeAllConnections();
    server.close();
  };
  return service;
}

const service = await startService();
after(service.stop);
const serve = () => serveApp({ settings: { EP_PUSH_TEST_ADDRESS: service.url } });

/**
 * Der echte Dienst ist im Test nicht erreichbar. Statt seiner vergibt der Browser hier
 * eine Adresse bei dem nachgebauten und merkt sie sich wie sonst auch.
 */
const useService = (context, name) =>
  context.addInitScript(({ url, name }) => {
    const subscription = () => ({
      endpoint: localStorage.getItem("test-endpoint"),
      unsubscribe: async () => {
        localStorage.removeItem("test-endpoint");
        return true;
      },
    });
    PushManager.prototype.getSubscription = async () => (localStorage.getItem("test-endpoint") ? subscription() : null);
    PushManager.prototype.subscribe = async (options) => {
      if (!options.userVisibleOnly || options.applicationServerKey.length !== 87) throw new Error("falsche Angaben");
      localStorage.setItem("test-endpoint", `${url}/${name}`);
      return subscription();
    };
  }, { url: service.url, name });

/** Kim ist Admin, Alex darf chatten. Beide sind angemeldet und erlauben Benachrichtigungen. */
async function two({ open, context, server, anotherBrowser }) {
  const kim = await open();
  await setUp(kim, server);
  await createProject(kim, { name: "Stadtfest" });
  await createAccount(kim, "Alex");
  for (const permission of [...READING, "write_chat"]) await grant(kim, "Alex", permission);
  await kim.getByText("Alles ist auf dem Server").waitFor();
  const other = await anotherBrowser();
  await useService(other.context, "alex");
  await other.context.grantPermissions(["notifications"]);
  const alex = await other.open();
  await signIn(alex, "Alex");
  await alex.getByRole("link", { name: /Stadtfest/ }).waitFor();
  await alex.evaluate(() => navigator.serviceWorker.ready);
  // Erst nach dem Neuladen gehört die Seite zum Service Worker.
  await alex.reload();
  await nav(alex, /^Chat/);
  await context.grantPermissions(["notifications"]);
  return { kim, alex, phone: other };
}

const section = (page) => page.getByRole("region", { name: "Benachrichtigungen bei geschlossener Website" });
const turnOn = (page) => button(page, "Auch bei geschlossener Website benachrichtigen");

async function say(page, text) {
  await page.getByLabel("Nachricht", { exact: true }).fill(text);
  await button(page, "Senden").click();
  await page.getByRole("log", { name: "Nachrichten" }).locator("article").filter({ hasText: text }).waitFor();
}

async function openChat(page) {
  await openProject(page, "Stadtfest");
  await page.getByRole("navigation", { name: "Bereiche des Projekts" }).getByRole("link", { name: "Chat" }).click();
}

/** Wartet, bis der Server etwas verschickt hat, und liefert die Adressen. */
async function woken() {
  for (let left = 80; left > 0 && service.woken.length === 0; left -= 1) await new Promise((next) => setTimeout(next, 100));
  return service.woken.splice(0);
}

/** Weckt den Service Worker so, wie es der Browser täte. */
async function deliver(page) {
  const session = await page.context().newCDPSession(page);
  const registration = new Promise((resolve) => {
    session.on("ServiceWorker.workerRegistrationUpdated", ({ registrations }) => {
      if (registrations.length > 0) resolve(registrations[0]);
    });
  });
  await session.send("ServiceWorker.enable");
  const { registrationId, scopeURL } = await registration;
  const origin = new URL(scopeURL).origin;
  await session.send("ServiceWorker.deliverPushMessage", { origin, registrationId, data: "" });
  // Erst danach fragen, siehe `countNotifications` in chat.test.mjs.
  await page.waitForTimeout(1000);
}

const shown = (page) =>
  page.evaluate(async () => {
    const worker = await navigator.serviceWorker.ready;
    return (await worker.getNotifications()).map(({ title, body, data }) => ({ title, body, data }));
  });

scenario("Einschalten, Nachricht bei geschlossener Website, Klick öffnet den Chat", async (tools) => {
  const { kim, alex, phone } = await two(tools);
  await section(alex).getByText("von Google, Apple, Mozilla oder Microsoft").waitFor();
  assert.equal(await section(alex).getByText("Für den ganzen Server").count(), 0);
  await turnOn(alex).click();
  await section(alex).getByText("Ist auf diesem Gerät an").waitFor();
  // Es bleibt an.
  await alex.reload();
  await section(alex).getByText("Ist auf diesem Gerät an").waitFor();
  await alex.close();

  await openChat(kim);
  await say(kim, "Der Bühnenplan ist geheim");
  assert.deepEqual(await woken(), ["/alex"]);

  // Eine Seite muss offen sein, um den Browser zu steuern. Diese ist nicht unsere App.
  const elsewhere = await phone.context.newPage();
  await elsewhere.goto(`${tools.server.url}api/server`);
  await deliver(elsewhere);
  const [news, ...more] = await elsewhere.evaluate(async () => {
    const worker = await navigator.serviceWorker.getRegistration("/");
    return (await worker.getNotifications()).map(({ title, body, data }) => ({ title, body, data }));
  });
  assert.deepEqual([news, more], [{ title: "Neue Nachricht", body: "", data: "#/chat" }, []]);

  // Den Klick selbst kann der Test nicht auslösen, wohl aber das Ziel öffnen.
  const page = await phone.open(news.data);
  await heading(page, "Chat").waitFor();
  await page.getByRole("main").getByRole("link", { name: /Stadtfest.*1 neu/ }).waitFor();

  await button(page, "Ausschalten").click();
  await turnOn(page).waitFor();
  await say(kim, "Noch etwas");
  await kim.waitForTimeout(5000);
  assert.deepEqual(service.woken, []);
}, { serve, full: true });

scenario("Ist die Seite offen, bleibt es bei ihrer genaueren Meldung", async (tools) => {
  const { kim, alex } = await two(tools);
  await turnOn(alex).click();
  await section(alex).getByText("Ist auf diesem Gerät an").waitFor();
  await alex.evaluate(() => { document.hasFocus = () => false; });
  await openChat(kim);
  await say(kim, "Aufbau um 8");
  assert.deepEqual(await woken(), ["/alex"]);
  await deliver(alex);
  const [one, ...more] = await shown(alex);
  assert.deepEqual([one.title, one.body, more], ["Kim in Stadtfest", "Aufbau um 8", []]);
}, { serve, full: true });

const test = (page) => button(page, "Testnachricht schicken");
const outcome = (page) => section(page).getByRole("status");

scenario("Die Testnachricht zeigt, ob etwas ankommt", async (tools) => {
  const { alex } = await two(tools);
  await turnOn(alex).waitFor();
  assert.equal(await test(alex).count(), 0);
  await turnOn(alex).click();
  await test(alex).click();
  await outcome(alex).getByText("Jetzt muss sie hier noch ankommen").waitFor();
  assert.ok(await test(alex).isDisabled());
  assert.deepEqual(await woken(), ["/alex"]);
  // Auch wenn Alex die Seite gerade ansieht.
  await deliver(alex);
  await outcome(alex).getByText("Die Testnachricht ist angekommen.").waitFor();
  assert.deepEqual(await shown(alex), [{ title: "Testnachricht", body: "Benachrichtigungen kommen auf diesem Gerät an.", data: "#/chat" }]);

  // Danach zählt wieder alles als echte Nachricht.
  await alex.evaluate(async () => {
    const worker = await navigator.serviceWorker.ready;
    for (const one of await worker.getNotifications()) one.close();
    document.hasFocus = () => false;
  });
  await deliver(alex);
  assert.deepEqual((await shown(alex)).map((one) => one.title), ["Neue Nachricht"]);

  // Kommt nichts, steht da, was zu prüfen ist.
  await alex.waitForTimeout(3000);
  await test(alex).click();
  assert.deepEqual(await woken(), ["/alex"]);
  await outcome(alex).getByText("hier ist sie nicht angekommen").waitFor({ timeout: 20_000 });
  await outcome(alex).getByText("Hat das Gerät Internet?").waitFor();
  await assertFitsPhone(alex);
  // Kommt sie doch noch, stimmt die Anzeige wieder.
  await deliver(alex);
  await outcome(alex).getByText("Die Testnachricht ist angekommen.").waitFor();
  await button(alex, "Ausschalten").click();
  await turnOn(alex).waitFor();
  assert.equal(await outcome(alex).innerText(), "");
}, { serve, full: true });

scenario("Lehnt der Dienst die Testnachricht ab, steht der Grund da", async (tools) => {
  const { alex } = await two(tools);
  try {
    await turnOn(alex).click();
    service.answer = [403, JSON.stringify({ reason: "BadJwtToken" })];
    await test(alex).click();
    await outcome(alex).getByText("(Status 403, „BadJwtToken“)").waitFor();
    // Was danach kommt, ist keine Testnachricht.
    await alex.evaluate(() => { document.hasFocus = () => false; });
    await deliver(alex);
    assert.deepEqual((await shown(alex)).map((one) => one.title), ["Neue Nachricht"]);

    await test(alex).click();
    await outcome(alex).getByText("Der letzte Test ist gerade erst gelaufen.").waitFor();

    // Der Server löscht ein Gerät, das der Dienst nicht mehr kennt.
    await alex.waitForTimeout(5000);
    service.answer = [410, ""];
    await test(alex).click();
    await outcome(alex).getByText("Der Dienst kennt dieses Gerät nicht mehr.").waitFor();
    assert.equal(await test(alex).count(), 0);
    service.answer = [201, ""];
    await turnOn(alex).click();
    await test(alex).waitFor();
    assert.equal(await outcome(alex).innerText(), "");
  } finally {
    service.answer = [201, ""];
    service.woken.splice(0);
  }
}, { serve, full: true });

/** Ein iPhone hält die Seite im Hintergrund an. Sie bekommt dann nichts mehr mit. */
scenario("Eine angehaltene Seite verdeckt Neues nicht", async (tools) => {
  const { alex, phone } = await two(tools);
  // Von früher steht noch eine genauere Meldung da.
  await alex.evaluate(async () => {
    const worker = await navigator.serviceWorker.ready;
    await worker.showNotification("Kim in Stadtfest", { body: "Von gestern", tag: "alt", data: "#/chat" });
    navigator.serviceWorker.onmessage = null;
  });
  const elsewhere = await phone.context.newPage();
  await elsewhere.goto(`${tools.server.url}api/server`);
  await deliver(elsewhere);
  // Die Antwort der Seite wartet der Service Worker ab.
  await elsewhere.waitForTimeout(1500);
  assert.deepEqual((await shown(alex)).map((one) => one.title).sort(), ["Kim in Stadtfest", "Neue Nachricht"]);
}, { serve, full: true });

scenario("Ein Admin schaltet es für alle ab und erlaubt es wieder", async (tools) => {
  const { kim, alex } = await two(tools);
  await turnOn(alex).click();
  await section(alex).getByText("Ist auf diesem Gerät an").waitFor();

  await kim.reload();
  await nav(kim, /^Chat/);
  await turnOn(kim).waitFor();
  await kim.getByText("Für den ganzen Server").click();
  await button(kim, "Für alle abschalten").click();
  await section(kim).getByText("Das hat ein Admin für diesen Server abgeschaltet.").waitFor();
  assert.equal(await turnOn(kim).count(), 0);

  await alex.reload();
  await section(alex).getByText("Das hat ein Admin für diesen Server abgeschaltet.").waitFor();
  assert.equal(await alex.evaluate(() => localStorage.getItem("test-endpoint")), null);

  await button(kim, "Für diesen Server erlauben").click();
  await turnOn(kim).waitFor();
  // Alex muss es selbst wieder einschalten.
  await alex.reload();
  await turnOn(alex).waitFor();
}, { serve, full: true });

scenario("Ohne erreichbaren Dienst sagt die Seite das, und auf dem Handy passt alles", async (tools) => {
  const { alex, phone } = await two(tools);
  await alex.evaluate(() => {
    PushManager.prototype.subscribe = async () => { throw new DOMException("kein Dienst", "AbortError"); };
  });
  await turnOn(alex).click();
  await section(alex).getByRole("alert").getByText("Der Browser hat keinen Dienst dafür erreicht.").waitFor();
  await turnOn(alex).waitFor();
  await assertFitsPhone(alex);
  await phone.context.setOffline(true);
  await alex.evaluate(() => dispatchEvent(new Event("offline")));
  await alex.getByText("Offline").waitFor();
  assert.ok(await turnOn(alex).isDisabled());
}, { serve, full: true, viewport: { width: 375, height: 740 } });

const IPHONE = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1";

/**
 * Ein iPhone, das nach dem Tippen fragt. `answers` sind die Antworten der Person, der
 * Reihe nach. `log` merkt sich, was in welcher Reihenfolge geschieht.
 */
async function askingPhone({ context, open, server }, answers) {
  await useService(context, "iphone");
  await context.grantPermissions(["notifications"]);
  await context.addInitScript((answers) => {
    // Läuft auch in der leeren Seite davor.
    if (location.protocol === "about:") return;
    window.log = [];
    const real = window.fetch;
    window.fetch = (request, ...more) => {
      const address = String(request.url ?? request);
      if (address.includes("api/push")) window.log.push("server");
      return real(request, ...more);
    };
    let permission = localStorage.getItem("test-permission") ?? "default";
    Object.defineProperty(Notification, "permission", { get: () => permission, configurable: true });
    window.setPermission = (now) => localStorage.setItem("test-permission", permission = now);
    Notification.requestPermission = async () => {
      window.log.push("question");
      window.setPermission(answers.shift());
      return permission;
    };
  }, answers);
  const page = await open();
  await setUp(page, server);
  await page.evaluate(() => navigator.serviceWorker.ready);
  await nav(page, /^Chat/);
  return page;
}

const onePhone = { serve, full: true, userAgent: IPHONE, viewport: { width: 390, height: 844 } };
const single = (page) => page.getByRole("region", { name: "Benachrichtigungen", exact: true });
const startSingle = (page) => button(page, "Benachrichtigungen einschalten");

scenario("Auf dem iPhone schaltet ein Tippen alles ein", async (tools) => {
  const page = await askingPhone(tools, ["default", "granted"]);
  await single(page).getByText("Dafür weckt ein Dienst von Apple dieses Gerät.").waitFor();
  assert.equal(await turnOn(page).count(), 0);
  await assertFitsPhone(page);

  // Wer die Frage wegwischt, kann es gleich noch einmal versuchen.
  await startSingle(page).click();
  await single(page).getByRole("alert").getByText("Ohne deine Erlaubnis geht es nicht.").waitFor();
  assert.equal(await page.evaluate(() => localStorage.getItem("test-endpoint")), null);

  await page.evaluate(() => { window.log = []; });
  await startSingle(page).click();
  await single(page).getByText("Ist auf diesem Gerät an").waitFor();
  assert.equal(await single(page).getByRole("alert").count(), 0);
  // Safari fragt nur, wenn davor nichts anderes geschieht.
  assert.equal(await page.evaluate(() => window.log[0]), "question");
  const saved = () => page.evaluate(async () => (await (await fetch("api/push")).json()).endpoint);
  assert.equal(await saved(), `${service.url}/iphone`);

  await page.reload();
  await single(page).getByText("Ist auf diesem Gerät an").waitFor();
  await button(page, "Ausschalten").click();
  await startSingle(page).waitFor();
  assert.ok(!(await saved()));
}, onePhone);

scenario("Lehnt jemand auf dem iPhone ab, steht dort, wo man es ändert", async (tools) => {
  const page = await askingPhone(tools, ["denied"]);
  await startSingle(page).click();
  await page.getByText("in den Einstellungen des Geräts unter „Mitteilungen“").waitFor();
  assert.equal(await startSingle(page).count(), 0);
  // Zurück aus den Einstellungen geht es ohne Neuladen weiter.
  await page.evaluate(() => {
    window.setPermission("granted");
    document.dispatchEvent(new Event("visibilitychange", { bubbles: true }));
  });
  await startSingle(page).click();
  await single(page).getByText("Ist auf diesem Gerät an").waitFor();
}, onePhone);

scenario("Hat ein Admin es abgeschaltet, fragt das iPhone gar nicht erst", async (tools) => {
  const page = await askingPhone(tools, ["granted"]);
  await single(page).getByText("Für den ganzen Server").click();
  await button(page, "Für alle abschalten").click();
  await single(page).getByText("Das hat ein Admin für diesen Server abgeschaltet.").waitFor();
  await page.reload();
  await single(page).getByText("Das hat ein Admin für diesen Server abgeschaltet.").waitFor();
  assert.equal(await startSingle(page).count(), 0);
  assert.ok(!(await page.evaluate(() => window.log)).includes("question"));
}, onePhone);

scenario("Auf dem iPhone steht, wie es geht", async (tools) => {
  await tools.context.addInitScript(() => { delete window.Notification; });
  const page = await tools.open();
  await setUp(page, tools.server);
  await nav(page, /^Chat/);
  await page.getByText("wenn der Event Planner auf dem Home-Bildschirm liegt").waitFor();
  const icon = await page.evaluate(async () => {
    const manifest = await (await fetch(document.querySelector("link[rel=manifest]").href)).json();
    const image = await fetch(document.querySelector("link[rel=apple-touch-icon]").href);
    return [manifest.display, manifest.icons[0].src, image.headers.get("content-type")];
  });
  assert.deepEqual(icon, ["standalone", "icon.png", "image/png"]);
}, { serve, userAgent: IPHONE });
