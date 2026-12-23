// Klicktests für den Chat mit dem echten Server.
import assert from "node:assert/strict";
import { assertFitsPhone, button, createAccount, createProject, grant, heading, nav, openProject, scenario, serveApp, setUp, signIn } from "./browser.mjs";

const allSent = (page) => page.getByText("Alles ist auf dem Server").waitFor();
const log = (page) => page.getByRole("log", { name: "Nachrichten" });
const message = (page, text) => log(page).locator("article").filter({ hasText: text });
const input = (page) => page.getByLabel("Nachricht", { exact: true });
const menu = (page, name) => page.getByRole("navigation", { name: "Hauptmenü" }).getByRole("link", { name, exact: true });
const row = (page, name) => page.getByRole("main").getByRole("link", { name });

async function say(page, text) {
  await input(page).fill(text);
  await button(page, "Senden").click();
  await message(page, text).waitFor();
}

async function openChat(page, project) {
  await openProject(page, project);
  await page.getByRole("navigation", { name: "Bereiche des Projekts" }).getByRole("link", { name: "Chat" }).click();
  await log(page).waitFor();
}

async function openDirect(page, name) {
  await nav(page, /^Chat/);
  await page.getByLabel("Neue Direktnachricht an").selectOption({ label: name });
  await heading(page, name).waitFor();
}

/** Kim ist Admin, Alex und Zoe dürfen chatten. Alle sind angemeldet, es gibt ein Projekt. */
async function three({ open, context, server, anotherBrowser }) {
  const kim = await open();
  await setUp(kim, server);
  await createProject(kim, { name: "Stadtfest" });
  const people = [];
  for (const name of ["Alex", "Zoe"]) {
    await createAccount(kim, name);
    await grant(kim, name, "write_chat");
  }
  await allSent(kim);
  for (const name of ["Alex", "Zoe"]) {
    const other = await anotherBrowser();
    const page = await other.open();
    await signIn(page, name);
    await page.getByRole("link", { name: /Stadtfest/ }).waitFor();
    people.push({ page, context: other.context });
  }
  // Damit auch Kim die neuen Namen kennt.
  await kim.reload();
  await allSent(kim);
  return { kim: { page: kim, context }, alex: people[0], zoe: people[1] };
}

/** Kim sperrt, entsperrt oder löscht ein Konto über die Schnittstelle. */
const changeAccount = (page, name, change) =>
  page.evaluate(
    async ([name, change]) => {
      const people = await (await fetch("api/people")).json();
      const account = people.find((one) => one.name === name).id;
      const headers = { "content-type": "application/json" };
      const answer = change === "delete"
        ? await fetch(`api/accounts/${account}`, { method: "DELETE" })
        : await fetch("api/accounts/blocked", { method: "PUT", headers, body: JSON.stringify({ account, blocked: change === "block" }) });
      if (!answer.ok) throw new Error(`Status ${answer.status}`);
    },
    [name, change],
  );

const everythingStored = (page) =>
  page.evaluate(async () => {
    const name = `event-planner-${localStorage.getItem("account-id")}`;
    const request = (work) => new Promise((resolve, reject) => {
      work.onsuccess = () => resolve(work.result);
      work.onerror = reject;
    });
    const database = await request(indexedDB.open(name));
    const changes = await request(database.transaction("changes").objectStore("changes").getAll());
    database.close();
    return changes.join("\n");
  });

/** Als wäre gerade ein anderes Programm vorn. */
const lookAway = (page) => page.evaluate(() => { document.hasFocus = () => false; });
const lookBack = (page) => page.evaluate(() => { delete document.hasFocus; dispatchEvent(new Event("focus")); });
const shown = (page) =>
  page.evaluate(async () => {
    const worker = await navigator.serviceWorker.ready;
    return (await worker.getNotifications()).map(({ title, body, data }) => ({ title, body, data }));
  });

/**
 * Zählt in `notified`, was die Seite gemeldet hat. Wiederholt nach `shown` zu
 * fragen geht nicht: Chromium verwirft dabei jede Benachrichtigung, die gerade
 * erst entsteht.
 */
const countNotifications = (page) =>
  page.evaluate(() => {
    const worker = ServiceWorkerRegistration.prototype;
    const show = worker.showNotification;
    window.notified = 0;
    worker.showNotification = async function (...all) {
      await show.apply(this, all);
      window.notified += 1;
    };
  });

async function eventually(what, check) {
  for (let wait = 0; wait < 80; wait += 1) {
    if (await check()) return;
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  assert.fail(what);
}

scenario("Projekt-Chat: schreiben, ungelesen, lesen, löschen", async (tools) => {
  const { kim, alex } = await three(tools);
  await openChat(kim.page, "Stadtfest");
  await say(kim.page, "Aufbau um 8 Uhr\nam Tor 3");
  await menu(alex.page, "Chat (1)").waitFor();
  await alex.page.getByText("Kim in Stadtfest: Aufbau um 8 Uhr am Tor 3").waitFor();

  await menu(alex.page, "Chat (1)").click();
  await row(alex.page, /Stadtfest.*1 neu/).click();
  await message(alex.page, "Aufbau um 8 Uhr").getByText("Kim").waitFor();
  await menu(alex.page, "Chat").waitFor();
  assert.equal(await message(alex.page, "Aufbau").getByRole("button").count(), 0);

  // Mit der Eingabetaste, Umschalt macht eine neue Zeile.
  await input(alex.page).fill("");
  await input(alex.page).pressSequentially("Bin da");
  await alex.page.keyboard.press("Shift+Enter");
  await alex.page.keyboard.type("mit Kabeln");
  await alex.page.keyboard.press("Enter");
  await message(kim.page, "mit Kabeln").getByText("Alex").waitFor();
  assert.equal(await input(alex.page).inputValue(), "");
  // Kim sieht den Chat schon, also ist nichts ungelesen.
  await menu(kim.page, "Chat").waitFor();

  // Gelesen bleibt gelesen, auch nach dem Neuladen.
  await alex.page.reload();
  await message(alex.page, "Aufbau").waitFor();
  await menu(alex.page, "Chat").waitFor();

  // Kim ist Admin und räumt auf.
  await message(kim.page, "mit Kabeln").getByRole("button", { name: /^Löschen/ }).click();
  await kim.page.getByRole("dialog").getByText("Wiederherstellen lässt sie sich nicht.").waitFor();
  await kim.page.getByRole("dialog").getByRole("button", { name: "Löschen" }).click();
  await message(alex.page, "mit Kabeln").waitFor({ state: "detached" });
  await nav(kim.page, "Gelöschtes");
  await heading(kim.page, "Gelöschtes").waitFor();
  assert.equal(await kim.page.getByRole("main").getByText("mit Kabeln").count(), 0);
}, { serve: serveApp });

scenario("Direktnachrichten erreichen nur die eine Person, auch kein Admin liest mit", async (tools) => {
  const { kim, alex, zoe } = await three(tools);
  await openDirect(alex.page, "Zoe");
  await say(alex.page, "Überraschung für Kim");
  await menu(zoe.page, "Chat (1)").click();
  await row(zoe.page, /^Alex.*1 neu/).click();
  await heading(zoe.page, "Alex").waitFor();
  await say(zoe.page, "Bin dabei");
  await message(alex.page, "Bin dabei").waitFor();

  // Danach kommt etwas an, das Kim sehen darf. Erst dann ist sicher alles da.
  await openChat(alex.page, "Stadtfest");
  await say(alex.page, "für alle");
  await menu(kim.page, "Chat (1)").waitFor();
  const stored = await everythingStored(kim.page);
  assert.ok(stored.includes("für alle"));
  assert.ok(!stored.includes("Überraschung") && !stored.includes("Bin dabei"));
  assert.ok((await everythingStored(zoe.page)).includes("Überraschung"));
}, { serve: serveApp });

scenario("Ohne Netz geschrieben, später gesendet und trotzdem ungelesen", async (tools) => {
  const { kim, alex } = await three(tools);
  await openChat(alex.page, "Stadtfest");
  await openChat(kim.page, "Stadtfest");
  await alex.context.setOffline(true);
  await alex.page.evaluate(() => dispatchEvent(new Event("offline")));
  await alex.page.getByText("Offline").waitFor();
  await say(alex.page, "aus dem Keller");
  await message(alex.page, "aus dem Keller").getByText("Wird gesendet, sobald").waitFor();
  await say(kim.page, "von oben");
  await nav(kim.page, "Projekte");

  await alex.context.setOffline(false);
  await alex.page.evaluate(() => dispatchEvent(new Event("online")));
  await message(alex.page, "von oben").waitFor();
  await message(alex.page, "Wird gesendet").waitFor({ state: "detached" });
  // Älter als die letzte gelesene Nachricht, aber eben erst angekommen.
  await menu(kim.page, "Chat (1)").waitFor();
}, { serve: serveApp });

scenario("Gesperrte und gelöschte Personen stehen nicht zur Auswahl, und nichts geht still verloren", async (tools) => {
  const { kim, alex } = await three(tools);
  const choices = (page) => page.getByLabel("Neue Direktnachricht an").getByRole("option").allTextContents();
  const directWithZoe = async (page) => {
    await nav(page, /^Chat/);
    await row(page, /^Zoe/).click();
    await heading(page, "Zoe").waitFor();
  };
  await openDirect(alex.page, "Zoe");
  await say(alex.page, "Kommst du?");
  await allSent(alex.page);

  await changeAccount(kim.page, "Zoe", "block");
  await alex.page.reload();
  await alex.page.getByText("Zoe ist gesperrt und kann hier nichts lesen.").waitFor();
  assert.equal(await input(alex.page).count(), 0);
  await message(alex.page, "Kommst du?").waitFor();
  await nav(alex.page, /^Chat/);
  await heading(alex.page, "Chat").waitFor();
  assert.deepEqual(await choices(alex.page), ["Neue Nachricht an …", "Kim"]);

  await changeAccount(kim.page, "Zoe", "unblock");
  await alex.page.reload();
  await alex.page.getByLabel("Neue Direktnachricht an").getByRole("option", { name: "Zoe" }).waitFor({ state: "attached" });
  await directWithZoe(alex.page);
  await input(alex.page).waitFor();

  // Ohne Netz weiß Alex noch nicht, dass Zoe gelöscht wird.
  await alex.context.setOffline(true);
  await alex.page.evaluate(() => dispatchEvent(new Event("offline")));
  await alex.page.getByText("Offline").waitFor();
  await say(alex.page, "Tor 3 ist offen");
  await changeAccount(kim.page, "Zoe", "delete");
  await alex.context.setOffline(false);
  await alex.page.evaluate(() => dispatchEvent(new Event("online")));
  const refused = alex.page.getByRole("region", { name: "Abgelehnte Änderungen" });
  await refused.getByText("Die Person hat kein Konto mehr und bekommt die Nachricht nicht.").waitFor();
  await refused.getByText("Tor 3 ist offen", { exact: true }).waitFor();
  await alex.page.getByText("Zoe hat kein Konto mehr und bekommt keine Nachrichten.").waitFor();
  assert.equal(await input(alex.page).count(), 0);
  await message(alex.page, "Kommst du?").waitFor();
  await message(alex.page, "Tor 3 ist offen").waitFor({ state: "detached" });
  await nav(alex.page, /^Chat/);
  await heading(alex.page, "Chat").waitFor();
  assert.deepEqual(await choices(alex.page), ["Neue Nachricht an …", "Kim"]);
}, { serve: serveApp });

scenario("Benachrichtigung, wenn die Seite nicht vorn ist, und keine von stummen Chats", async (tools) => {
  const { kim, alex } = await three(tools);
  await kim.context.grantPermissions(["notifications"]);
  await kim.page.reload();
  await kim.page.evaluate(() => navigator.serviceWorker.ready);
  await allSent(kim.page);
  await nav(kim.page, /^Chat/);
  await kim.page.getByText("Benachrichtigungen sind auf diesem Gerät an").waitFor();
  await openChat(kim.page, "Stadtfest");
  await openChat(alex.page, "Stadtfest");

  // Vorn und offen: nichts melden.
  await say(alex.page, "eins");
  await message(kim.page, "eins").waitFor();
  await kim.page.waitForTimeout(1200);
  assert.deepEqual(await shown(kim.page), []);

  await countNotifications(kim.page);
  await lookAway(kim.page);
  await say(alex.page, "zwei");
  await kim.page.waitForFunction(() => window.notified === 1);
  await kim.page.waitForTimeout(500);
  const [one] = await shown(kim.page);
  assert.equal(one.title, "Alex in Stadtfest");
  assert.equal(one.body, "zwei");
  assert.match(one.data, /^#\/projekte\/[0-9a-f]+\/chat$/);
  await menu(kim.page, "Chat (1)").waitFor();
  await lookBack(kim.page);
  await menu(kim.page, "Chat").waitFor();

  await button(kim.page, "Stummschalten").click();
  await lookAway(kim.page);
  await say(alex.page, "drei");
  await message(kim.page, "drei").waitFor();
  await kim.page.waitForTimeout(1200);
  assert.equal((await shown(kim.page)).length, 1);
  await menu(kim.page, "Chat").waitFor();
  await nav(kim.page, /^Chat/);
  await row(kim.page, /Stadtfest.*Stummgeschaltet.*1 neu/).waitFor();

  // Stumm bleibt stumm nach dem Neuladen, bis man es wieder einschaltet.
  await kim.page.reload();
  await row(kim.page, /Stadtfest.*Stummgeschaltet/).click();
  await button(kim.page, "Stumm, wieder einschalten").click();
  await button(kim.page, "Stummschalten").waitFor();
}, { serve: serveApp, full: true });

scenario("Ohne das Recht bleibt die Nachricht mit Grund stehen, HTML bleibt Text", async (tools) => {
  const { kim, alex } = await three(tools);
  await openChat(alex.page, "Stadtfest");
  await say(alex.page, "<img src=x onerror=\"window.hacked = 1\"> hallo");
  await openChat(kim.page, "Stadtfest");
  await message(kim.page, "<img src=x").waitFor();
  assert.equal(await log(kim.page).locator("img").count(), 0);
  assert.equal(await kim.page.evaluate(() => window.hacked), undefined);

  await grant(kim.page, "Alex", "write_chat", false);
  await input(alex.page).fill("geht nicht mehr");
  await button(alex.page, "Senden").click();
  const refused = alex.page.getByRole("region", { name: "Abgelehnte Änderungen" });
  await refused.getByText("Dafür fehlt das Recht „Chatten“.").waitFor();
  await refused.getByText("geht nicht mehr", { exact: true }).waitFor();
  assert.equal(await message(kim.page, "geht nicht mehr").count(), 0);
}, { serve: serveApp });

scenario("Auf dem Handy passt alles", async (tools) => {
  const { kim, alex } = await three(tools);
  await openChat(kim.page, "Stadtfest");
  await say(kim.page, `Sehr${"lang".repeat(60)}`);
  for (let number = 1; number <= 12; number += 1) await say(kim.page, `Nachricht ${number}.`);
  await assertFitsPhone(kim.page);
  // Die neueste Nachricht ist zu sehen, ohne zu scrollen.
  await openChat(alex.page, "Stadtfest");
  await eventually("ganz unten", () =>
    log(alex.page).evaluate((list) => list.scrollHeight > list.clientHeight && list.scrollHeight - list.scrollTop - list.clientHeight < 5));
  await nav(kim.page, /^Chat/);
  await heading(kim.page, "Chat").waitFor();
  await assertFitsPhone(kim.page);
  await openDirect(kim.page, "Alex");
  await assertFitsPhone(kim.page);
}, { serve: serveApp, viewport: { width: 390, height: 844 }, hasTouch: true });

scenario("Ohne Server gibt es keinen Chat", async ({ open }) => {
  const page = await open("#/chat");
  await page.getByText("Ein Chat braucht einen Server mit Konten.").waitFor();
  assert.equal(await menu(page, "Chat").count(), 0);
});
