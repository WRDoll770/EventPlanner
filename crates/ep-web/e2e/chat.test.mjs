// Klicktests für den Chat mit dem echten Server.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { assertFitsPhone, button, createAccount, createProject, grant, heading, nav, openProject, scenario, serveApp, setUp, signIn } from "./browser.mjs";
import { clip, pdf, photo } from "./media.mjs";

const allSent = (page) => page.getByText("Alles ist auf dem Server").waitFor();
const log = (page) => page.getByRole("log", { name: "Nachrichten" });
const message = (page, text) => log(page).locator("article").filter({ hasText: text });
const input = (page) => page.getByLabel("Nachricht", { exact: true });
const menu = (page, name) => page.getByRole("navigation", { name: "Hauptmenü" }).getByRole("link", { name, exact: true });
const row = (page, name) => page.getByRole("main").getByRole("link", { name });

async function say(page, text) {
  await input(page).fill(text);
  await button(page, "Senden").click();
  // Ein Zeilenumbruch ist ein eigenes Element, darum genügt die erste Zeile.
  await message(page, text.split("\n")[0]).waitFor();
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
    for (const permission of ["write_chat", "write_direct"]) await grant(kim, name, permission);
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

/** Der Server antwortet auf den nächsten Abgleich von Gelesenem und Stummem. */
const exchanged = (page) => page.waitForResponse((answer) => answer.url().endsWith("/api/chat/state") && answer.ok());

/** Fragt sofort nach Neuem von den anderen Geräten, statt eine halbe Minute zu warten. */
async function askNow(page) {
  const answer = exchanged(page);
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  await answer;
}

scenario("Gelesen und stumm gilt auf allen eigenen Geräten, auch nach einer Zeit ohne Netz", async (tools) => {
  const { kim, alex, zoe } = await three(tools);
  const unread = (page, number) => menu(page, number ? `Chat (${number})` : "Chat").waitFor();
  await openChat(kim.page, "Stadtfest");
  await say(kim.page, "Aufbau um 8");
  await openDirect(kim.page, "Alex");
  await say(kim.page, "Hast du Zeit?");
  await unread(alex.page, 2);

  // Ein neues Gerät kennt sofort, was noch ungelesen ist.
  const other = await tools.anotherBrowser();
  const phone = await other.open();
  await signIn(phone, "Alex");
  await unread(phone, 2);

  // Beide lesen ohne Netz etwas anderes.
  for (const { page, context } of [alex, { page: phone, context: other.context }]) {
    await context.setOffline(true);
    await page.evaluate(() => dispatchEvent(new Event("offline")));
    await page.getByText("Offline").waitFor();
  }
  await nav(alex.page, /^Chat/);
  await row(alex.page, /Stadtfest/).click();
  await message(alex.page, "Aufbau um 8").waitFor();
  await unread(alex.page, 1);
  await nav(phone, /^Chat/);
  await row(phone, /^Kim/).click();
  await message(phone, "Hast du Zeit?").waitFor();
  await unread(phone, 1);
  await button(phone, "Stummschalten").click();

  for (const { page, context } of [{ page: phone, context: other.context }, alex]) {
    await context.setOffline(false);
    const answer = exchanged(page);
    await page.evaluate(() => dispatchEvent(new Event("online")));
    await answer;
  }
  await askNow(phone);
  await askNow(alex.page);
  await unread(alex.page, 0);
  await askNow(phone);
  await unread(phone, 0);
  await nav(alex.page, /^Chat/);
  await row(alex.page, /Kim.*Stummgeschaltet/).waitFor();

  // Wieder laut gilt auch auf dem Gerät, das den Chat stumm geschaltet hat.
  await row(alex.page, /Kim.*Stummgeschaltet/).click();
  const sent = exchanged(alex.page);
  await button(alex.page, "Stumm, wieder einschalten").click();
  await sent;
  await askNow(phone);
  await button(phone, "Stummschalten").waitFor();

  // Zoe merkt von allem nichts.
  await askNow(zoe.page);
  await unread(zoe.page, 1);
}, { serve: serveApp });

scenario("War die Seite beim ersten Mal nur kurz offen, ist Neues trotzdem ungelesen", async (tools) => {
  const kim = await tools.open();
  await setUp(kim, tools.server);
  await createProject(kim, { name: "Stadtfest" });
  await createAccount(kim, "Alex");
  await grant(kim, "Alex", "write_chat");
  const other = await tools.anotherBrowser();
  // Der Server ist zu langsam für den kurzen Besuch.
  await other.context.route("**/api/chat/state", (route) => route.abort());
  const first = await other.open();
  await signIn(first, "Alex");
  await first.getByRole("link", { name: /Stadtfest/ }).waitFor();
  await first.close();
  await openChat(kim, "Stadtfest");
  await say(kim, "Aufbau um 8");
  await allSent(kim);
  await other.context.unroute("**/api/chat/state");
  await menu(await other.open(), "Chat (1)").waitFor();
}, { serve: serveApp });

scenario("Was ein Browser sich früher selbst gemerkt hat, gilt weiter", async (tools) => {
  const { kim, alex } = await three(tools);
  await openChat(kim.page, "Stadtfest");
  await say(kim.page, "Aufbau um 8");
  await openChat(alex.page, "Stadtfest");
  await message(alex.page, "Aufbau um 8").waitFor();
  await menu(alex.page, "Chat").waitFor();

  // Vor dem Abgleich stand im Speicher nur, was stumm ist, ohne Zeit.
  const other = await tools.anotherBrowser();
  const old = await other.open();
  await signIn(old, "Zoe");
  await menu(old, "Chat (1)").waitFor();
  const project = new URL(alex.page.url()).hash.match(/[0-9a-f]{32}/)[0];
  await old.evaluate((project) => {
    const me = localStorage.getItem("account-id");
    localStorage.setItem(`chat-muted-${me}`, `project ${project}`);
  }, project);
  const sent = exchanged(old);
  await old.reload();
  await sent;
  await nav(old, /^Chat/);
  await row(old, /Stadtfest.*Stummgeschaltet.*1 neu/).waitFor();
}, { serve: serveApp });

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
  await refused.getByText("Dafür fehlt das Recht „Projekt-Chat schreiben“.").waitFor();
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

const file = (name, content) => ({ name, mimeType: "application/octet-stream", buffer: Buffer.from(content) });
const attach = (page, files) => page.locator("input[type=file]:not([accept])").setInputFiles(files);
const picked = (page) => page.getByRole("list", { name: "Angehängt" }).getByRole("listitem");
const send = (page) => button(page, "Senden").click();
const isShown = (image) => eventually("das Bild ist da", () => image.evaluate((image) => image.complete && image.naturalWidth > 0));

async function download(page, name) {
  const [started] = await Promise.all([
    page.waitForEvent("download"),
    page.getByRole("link", { name: `Herunterladen: ${name}` }).click(),
  ]);
  assert.equal(started.suggestedFilename(), name);
  return readFile(await started.path());
}

scenario("Bilder und Dateien: anhängen, ansehen, herunterladen, löschen", async (tools) => {
  const { kim, alex, zoe } = await three(tools);
  await openDirect(alex.page, "Zoe");
  const plan = Buffer.alloc(2_500_000, "Stromplan ");
  await attach(alex.page, [photo, file("Falsch.txt", "x")]);
  await attach(alex.page, [file("Plan.pdf", plan)]);
  assert.equal(await picked(alex.page).count(), 3);
  await button(alex.page, "Entfernen: Falsch.txt").click();

  // Der Entwurf übersteht den Wechsel auf eine andere Seite.
  await nav(alex.page, "Projekte");
  await openDirect(alex.page, "Zoe");
  assert.equal(await picked(alex.page).count(), 2);
  await send(alex.page);
  await picked(alex.page).first().waitFor({ state: "detached" });

  await menu(zoe.page, "Chat (1)").click();
  await row(zoe.page, /^Alex.*2 Dateien.*1 neu/).click();
  const preview = button(zoe.page, "Bild Bühne.png groß zeigen");
  await isShown(preview.locator("img"));
  assert.ok((await download(zoe.page, "Plan.pdf")).equals(plan));
  await preview.click();
  const dialog = zoe.page.getByRole("dialog", { name: "Bild" });
  await isShown(dialog.getByRole("img", { name: "Bühne.png" }));
  await dialog.getByRole("button", { name: "Schließen" }).click();
  await dialog.waitFor({ state: "detached" });

  // Auch wer die Adresse kennt, bekommt als Admin nichts.
  const address = await zoe.page.getByRole("link", { name: "Herunterladen: Plan.pdf" }).getAttribute("href");
  const status = (page) => page.evaluate(async (address) => (await fetch(address)).status, address);
  assert.equal(await status(zoe.page), 200);
  assert.equal(await status(kim.page), 404);

  await log(alex.page).getByRole("button", { name: "Löschen: 2 Dateien" }).click();
  await alex.page.getByRole("dialog").getByRole("button", { name: "Löschen" }).click();
  await log(zoe.page).locator("article").waitFor({ state: "detached" });
  assert.equal(await status(zoe.page), 404);
}, { serve: serveApp });

const width = (page, name) => page.getByLabel(name, { exact: true }).evaluate((video) => video.videoWidth);

scenario("PDF und Text ansehen, auch ohne herunterladen zu dürfen", async (tools) => {
  const { kim, alex } = await three(tools);
  await grant(kim.page, "Alex", "download_files", false);
  await openChat(kim.page, "Stadtfest");
  await attach(kim.page, [
    file("Plan.pdf", pdf("1 0 0", "0 0 1")),
    file("Kabel.txt", "Zeile 1\n<b>kein Fett</b>"),
    file("Getarnt.pdf", "PK\x03\x04"),
    file("Alles.zip", "PK\x03\x04"),
  ]);
  await send(kim.page);
  await openChat(alex.page, "Stadtfest");
  const dialog = alex.page.getByRole("dialog", { name: "Datei ansehen" });
  const view = (page, name) => button(page, `Ansehen: ${name}`).click();
  const close = async () => {
    await button(dialog, "Schließen").click();
    await dialog.waitFor({ state: "detached" });
  };
  for (const size of [null, { width: 390, height: 844 }]) {
    if (size) await alex.page.setViewportSize(size);
    await view(alex.page, "Plan.pdf");
    await dialog.getByRole("img", { name: "Seite 1 von 2" }).locator("canvas").waitFor();
    await dialog.getByText("Zum Herunterladen fehlt dir das Recht „Dateien herunterladen“.").waitFor();
    assert.equal(await dialog.getByRole("link").count(), 0);
    await assertFitsPhone(alex.page);
    await close();
    await view(alex.page, "Kabel.txt");
    const text = dialog.getByRole("region", { name: "Kabel.txt" });
    await text.waitFor();
    assert.equal(await text.textContent(), "Zeile 1\n<b>kein Fett</b>");
    await assertFitsPhone(alex.page);
    await close();
  }
  // Ein umbenanntes Archiv gibt der Server nicht heraus.
  await view(alex.page, "Getarnt.pdf");
  await dialog.getByRole("alert").getByText("Dateien herunterladen").waitFor();
  await close();
  await log(alex.page).getByText("Alles.zip").waitFor();
  assert.equal(await button(alex.page, "Ansehen: Alles.zip").count(), 0);

  // Wer herunterladen darf, kann es auch aus der Ansicht.
  await view(kim.page, "Kabel.txt");
  await kim.page.getByRole("dialog").getByRole("link", { name: "Herunterladen: Kabel.txt" }).waitFor();

  await alex.context.setOffline(true);
  await alex.page.evaluate(() => dispatchEvent(new Event("offline")));
  await log(alex.page).getByText("Ansehen geht nur mit Verbindung zum Server.").first().waitFor();
  assert.equal(await button(alex.page, "Ansehen: Plan.pdf").count(), 0);
}, { serve: serveApp });

scenario("Videos zeigen gleich ein Bild und spielen im Chat", async (tools) => {
  const { alex, zoe } = await three(tools);
  await openDirect(alex.page, "Zoe");
  await attach(alex.page, [clip, file("Kaputt.mp4", "kein Video")]);
  await eventually("die Vorschau ist da", async () => (await width(alex.page, clip.name)) === 160);
  await send(alex.page);
  await picked(alex.page).first().waitFor({ state: "detached" });

  await openDirect(zoe.page, "Alex");
  const video = log(zoe.page).getByLabel(clip.name, { exact: true });
  await eventually("das erste Bild ist da", () => video.evaluate((video) => video.videoWidth === 160 && video.readyState >= 2));
  assert.ok(await video.evaluate((video) => video.paused));
  await video.evaluate((video) => video.play());
  await eventually("es spielt", () => video.evaluate((video) => video.currentTime > 0.5));
  assert.ok((await download(zoe.page, clip.name)).equals(clip.buffer));
  await zoe.page.getByText("Das lässt sich hier nicht anzeigen.").waitFor();
  await zoe.page.getByRole("link", { name: "Herunterladen: Kaputt.mp4" }).waitFor();
}, { serve: serveApp });

scenario("Ohne Netz bleiben Dateien auch nach dem Neuladen liegen und gehen später weg", async (tools) => {
  const { kim, alex } = await three(tools);
  await openChat(alex.page, "Stadtfest");
  await openChat(kim.page, "Stadtfest");
  await alex.page.evaluate(() => navigator.serviceWorker.ready);
  await alex.page.reload();
  await log(alex.page).waitFor();
  await alex.context.setOffline(true);
  await alex.page.evaluate(() => dispatchEvent(new Event("offline")));
  await attach(alex.page, [photo]);
  await input(alex.page).fill("Bühne steht");
  await send(alex.page);
  await message(alex.page, "Bühne steht").getByText("Wird gesendet, sobald").waitFor();
  assert.equal(await input(alex.page).inputValue(), "");
  await attach(alex.page, [file("Irrtum.txt", "x")]);
  await send(alex.page);
  await message(alex.page, "Irrtum.txt").getByRole("button", { name: /^Verwerfen/ }).click();
  await message(alex.page, "Irrtum.txt").waitFor({ state: "detached" });

  await alex.page.reload();
  await message(alex.page, "Bühne steht").getByText("Wird gesendet, sobald").waitFor();
  await alex.page.getByText("1 Eintrag wartet auf den Server").waitFor();
  await button(alex.page, "Abmelden").click();
  await alex.page.getByRole("dialog").getByText("1 Eintrag ist noch nicht auf dem Server.").waitFor();
  await button(alex.page, "Abbrechen").click();

  await alex.context.setOffline(false);
  await alex.page.evaluate(() => dispatchEvent(new Event("online")));
  await isShown(message(kim.page, "Bühne steht").locator("img"));
  await message(alex.page, "Bühne steht").getByText("Wird gesendet").waitFor({ state: "detached" });
  assert.equal(await message(alex.page, "Bühne steht").count(), 1);
  await allSent(alex.page);

  // Ein Bild, das noch nicht geladen ist, sagt ohne Netz warum.
  await alex.context.setOffline(true);
  await alex.page.evaluate(() => dispatchEvent(new Event("offline")));
  await nav(alex.page, "Projekte");
  await openChat(alex.page, "Stadtfest");
  await alex.page.getByText("nur mit Verbindung zum Server zu sehen").waitFor();
}, { serve: serveApp });

scenario("Dateien gehen auch weg, wenn der Browser nur reine Bytes speichert", async (tools) => {
  const { kim, alex } = await three(tools);
  await openChat(alex.page, "Stadtfest");
  await openChat(kim.page, "Stadtfest");
  await alex.page.evaluate(() => navigator.serviceWorker.ready);
  await alex.page.reload();
  await log(alex.page).waitFor();
  // So verhält sich WebKit in privaten Fenstern.
  await alex.page.evaluate(() => {
    window.refused = 0;
    const put = IDBObjectStore.prototype.put;
    IDBObjectStore.prototype.put = function (value, ...key) {
      const request = put.call(this, value, ...key);
      if (value.files?.some(({ data }) => data instanceof Blob)) {
        window.refused += 1;
        this.transaction.abort();
      }
      return request;
    };
  });
  await alex.context.setOffline(true);
  await alex.page.evaluate(() => dispatchEvent(new Event("offline")));
  const plan = Buffer.alloc(2_500_000, "Stromplan ");
  await attach(alex.page, [photo, file("Plan.pdf", plan), file("Leer.txt", "")]);
  await input(alex.page).fill("Bühne steht");
  await send(alex.page);
  await message(alex.page, "Bühne steht").getByText("Wird gesendet, sobald").waitFor();
  assert.equal(await alex.page.evaluate(() => window.refused), 1);

  await alex.page.reload();
  await message(alex.page, "Bühne steht").getByText("Wird gesendet, sobald").waitFor();
  await isShown(message(alex.page, "Bühne steht").locator("img"));
  await alex.context.setOffline(false);
  await alex.page.evaluate(() => dispatchEvent(new Event("online")));
  await isShown(message(kim.page, "Bühne steht").locator("img"));
  assert.ok((await download(kim.page, "Plan.pdf")).equals(plan));
  assert.equal((await download(kim.page, "Leer.txt")).length, 0);
  await allSent(alex.page);
  assert.equal(await message(alex.page, "Bühne steht").count(), 1);
}, { serve: serveApp });

scenario("Einfügen, Ziehen und nichts, das im Browser ausgeführt wird", async (tools) => {
  const { alex } = await three(tools);
  await openChat(alex.page, "Stadtfest");
  const give = (target, type, name, content) =>
    target.evaluate((element, { type, name, content }) => {
      const data = new DataTransfer();
      data.items.add(new File([content], name));
      const options = { bubbles: true, cancelable: true };
      const event = type === "paste"
        ? new ClipboardEvent(type, { ...options, clipboardData: data })
        : new DragEvent(type, { ...options, dataTransfer: data });
      element.dispatchEvent(event);
    }, { type, name, content });
  const script = '<svg xmlns="http://www.w3.org/2000/svg" onload="window.hacked = 1"><script>window.hacked = 1</script></svg>';
  await give(input(alex.page), "paste", "Logo.svg", script);
  await give(log(alex.page), "drop", "Kaputt.png", script);
  assert.equal(await picked(alex.page).count(), 2);
  await send(alex.page);
  await alex.page.getByText("Das lässt sich hier nicht anzeigen.").waitFor();
  await alex.page.getByRole("link", { name: "Herunterladen: Kaputt.png" }).waitFor();
  assert.equal((await download(alex.page, "Logo.svg")).toString(), script);
  assert.equal(await log(alex.page).locator("img").count(), 0);
  assert.equal(await alex.page.evaluate(() => window.hacked), undefined);

  await attach(alex.page, Array.from({ length: 11 }, (_, number) => file(`${number}.txt`, "x")));
  await alex.page.getByText("Das sind zu viele Dateien. Erlaubt sind 10 je Nachricht.").waitFor();
  assert.equal(await picked(alex.page).count(), 10);
}, { serve: serveApp });

scenario("Ohne das Recht bleibt eine Datei mit Grund stehen, bis man sie verwirft", async (tools) => {
  const { kim, alex } = await three(tools);
  await openChat(alex.page, "Stadtfest");
  // Eins von beiden genügte noch zum Hochladen.
  for (const permission of ["write_chat", "write_direct"]) await grant(kim.page, "Alex", permission, false);
  await attach(alex.page, [photo]);
  await send(alex.page);
  const unsent = log(alex.page).locator("article");
  await unsent.getByText("Nicht gesendet. Dafür fehlt das Recht").waitFor();
  await grant(kim.page, "Alex", "write_chat");
  await button(alex.page, "Noch einmal versuchen").click();
  await isShown(button(alex.page, "Bild Bühne.png groß zeigen").locator("img"));
}, { serve: serveApp });

scenario("Sprachnachricht aufnehmen, senden und anhören", async (tools) => {
  const { kim, alex } = await three(tools);
  await alex.page.evaluate(() => {
    window.microphones = [];
    const { mediaDevices } = navigator;
    const ask = mediaDevices.getUserMedia.bind(mediaDevices);
    mediaDevices.getUserMedia = async (wanted) => {
      const stream = await ask(wanted);
      window.microphones.push(...stream.getTracks());
      return stream;
    };
  });
  const areOff = () => alex.page.evaluate(() => window.microphones.every(({ readyState }) => readyState === "ended"));
  await openChat(alex.page, "Stadtfest");
  await openChat(kim.page, "Stadtfest");
  const record = button(alex.page, "Sprachnachricht aufnehmen");

  await record.click();
  await alex.page.getByText("Aufnahme läuft 0:01").waitFor();
  await button(alex.page, "Abbrechen").click();
  await record.waitFor();
  assert.equal(await picked(alex.page).count(), 0);
  assert.ok(await areOff());

  await record.click();
  await alex.page.getByText("Aufnahme läuft 0:02").waitFor();
  assert.ok(!(await areOff()));
  await button(alex.page, "Aufnahme beenden").click();
  await picked(alex.page).getByLabel("Sprachnachricht", { exact: true }).waitFor();
  assert.ok(await areOff());
  await send(alex.page);

  await log(kim.page).getByRole("button", { name: /^Sprachnachricht anhören, 0:0\d$/ }).click();
  const player = log(kim.page).getByLabel("Sprachnachricht", { exact: true });
  await eventually("sie spielt", () => player.evaluate((audio) => audio.currentTime > 0.3 && !audio.error));

  // Wer den Chat verlässt, findet die Aufnahme dort wieder, und das Mikrofon ist aus.
  await record.click();
  await alex.page.getByText("Aufnahme läuft 0:01").waitFor();
  await nav(alex.page, "Projekte");
  await eventually("das Mikrofon ist aus", areOff);
  await openChat(alex.page, "Stadtfest");
  await picked(alex.page).first().waitFor();
  assert.equal(await picked(alex.page).count(), 1);
}, { serve: serveApp });

scenario("Die Dauer zählt ab dem Beginn der Aufnahme", async (tools) => {
  const { alex } = await three(tools);
  await openChat(alex.page, "Stadtfest");
  await alex.page.evaluate(() => {
    const { start } = MediaRecorder.prototype;
    MediaRecorder.prototype.start = function (...wanted) {
      window.started = performance.now();
      return start.apply(this, wanted);
    };
    new MutationObserver(() => {
      if (document.body.textContent.includes("Aufnahme läuft 0:01")) window.reached ??= performance.now();
    }).observe(document.body, { subtree: true, childList: true, characterData: true });
  });
  // Egal, wie lange der Chat schon offen ist.
  for (const wait of [0, 250, 500, 750]) {
    await alex.page.waitForTimeout(wait);
    await alex.page.evaluate(() => { window.reached = undefined; });
    await button(alex.page, "Sprachnachricht aufnehmen").click();
    const taken = await alex.page.waitForFunction(() => window.reached && window.reached - window.started);
    const millis = await taken.jsonValue();
    assert.ok(millis >= 990 && millis < 2000, `„0:01“ stand nach ${millis} ms da`);
    await button(alex.page, "Abbrechen").click();
  }
}, { serve: serveApp });

scenario("Eine Aufnahme, die erst nach der Rückkehr fertig wird, geht nicht verloren", async (tools) => {
  const { alex } = await three(tools);
  const { page } = alex;
  await page.evaluate(() => {
    const { stop } = MediaRecorder.prototype;
    MediaRecorder.prototype.stop = function () { window.finish = () => stop.call(this); };
  });
  const recordings = picked(page).getByLabel("Sprachnachricht", { exact: true });
  const leaveAndReturn = async () => {
    await nav(page, "Projekte");
    await heading(page, "Projekte").waitFor();
    await openChat(page, "Stadtfest");
  };
  await openChat(page, "Stadtfest");
  await attach(page, [file("Alt.txt", "x")]);
  await button(page, "Sprachnachricht aufnehmen").click();
  await page.getByText("Aufnahme läuft 0:01").waitFor();
  await leaveAndReturn();
  // Inzwischen geht es mit den Dateien weiter.
  await button(page, "Entfernen: Alt.txt").click();
  await attach(page, [file("Neu.txt", "x")]);
  await picked(page).filter({ hasText: "Neu.txt" }).waitFor();
  assert.equal(await recordings.count(), 0);
  await page.evaluate(() => window.finish());
  await recordings.waitFor();
  await leaveAndReturn();
  await recordings.waitFor();
  assert.equal(await picked(page).count(), 2);
  assert.equal(await picked(page).filter({ hasText: "Neu.txt" }).count(), 1);

  // Beendet jemand die Aufnahme und geht sofort, gilt dasselbe.
  await button(page, "Sprachnachricht aufnehmen").click();
  await page.getByText("Aufnahme läuft 0:01").waitFor();
  await button(page, "Aufnahme beenden").click();
  await leaveAndReturn();
  await page.evaluate(() => window.finish());
  await recordings.nth(1).waitFor();
  assert.equal(await picked(page).count(), 3);
}, { serve: serveApp });

scenario("Die Büroklammer öffnet am Rechner gleich die Dateiauswahl", async (tools) => {
  const { alex } = await three(tools);
  await openChat(alex.page, "Stadtfest");
  const [chooser] = await Promise.all([alex.page.waitForEvent("filechooser"), button(alex.page, "Datei anhängen").click()]);
  await chooser.setFiles([photo]);
  await picked(alex.page).waitFor();
}, { serve: serveApp });

scenario("Dateien auf dem Handy", async (tools) => {
  const { alex } = await three(tools);
  await openChat(alex.page, "Stadtfest");
  const clip = button(alex.page, "Datei anhängen");
  await clip.click();
  for (const [name, wanted] of [["Foto aufnehmen", "environment"], ["Foto auswählen", ""], ["Datei auswählen", ""]]) {
    const [chooser] = await Promise.all([alex.page.waitForEvent("filechooser"), button(alex.page, name).click()]);
    assert.equal(await chooser.element().evaluate((input) => input.getAttribute("capture") ?? ""), wanted);
    await button(alex.page, name).waitFor({ state: "detached" });
    await clip.click();
  }
  await assertFitsPhone(alex.page);
  await clip.click();
  assert.equal(await button(alex.page, "Fett").count(), 0);
  await button(alex.page, "Formatierung").click();
  await button(alex.page, "Emojis").click();
  await button(alex.page, "Fett").waitFor();
  await assertFitsPhone(alex.page);
  await button(alex.page, "Emojis").click();
  await attach(alex.page, [photo, file(`${"Sehrlang".repeat(20)}.pdf`, "x")]);
  await assertFitsPhone(alex.page);
  await send(alex.page);
  await isShown(button(alex.page, "Bild Bühne.png groß zeigen").locator("img"));
  await assertFitsPhone(alex.page);
  await button(alex.page, "Bild Bühne.png groß zeigen").click();
  await alex.page.getByRole("dialog", { name: "Bild" }).waitFor();
  await assertFitsPhone(alex.page);
}, { serve: serveApp, viewport: { width: 390, height: 844 }, hasTouch: true });

scenario("Text formatieren und Emojis einfügen", async (tools) => {
  const { kim, alex } = await three(tools);
  await openChat(alex.page, "Stadtfest");
  await openChat(kim.page, "Stadtfest");
  const text = input(alex.page);
  const select = (start, end) => text.evaluate((area, [start, end]) => area.setSelectionRange(start, end), [start, end]);
  await text.fill("Aufbau um 8");
  await select(0, 6);
  await button(alex.page, "Fett").click();
  assert.equal(await text.inputValue(), "**Aufbau** um 8");
  // Die Markierung bleibt, darum nimmt der nächste Klick die Formatierung zurück.
  await button(alex.page, "Fett").click();
  assert.equal(await text.inputValue(), "Aufbau um 8");
  await alex.page.keyboard.press("Control+b");
  await text.press("End");
  await button(alex.page, "Emojis").click();
  await button(alex.page, "Stecker").click();
  await alex.page.keyboard.type(" los");
  assert.equal(await text.inputValue(), "**Aufbau** um 8🔌 los");
  await alex.page.keyboard.press("Enter");
  const seen = message(kim.page, "um 8🔌 los");
  await seen.locator("strong", { hasText: /^Aufbau$/ }).waitFor();
  await alex.page.reload();
  await log(alex.page).waitFor();

  await text.fill("local a = 1\nprint(a)");
  await text.press("Control+a");
  await button(alex.page, "Code").click();
  await send(alex.page);
  assert.equal((await message(kim.page, "print(a)").locator("pre").innerText()).trim(), "local a = 1\nprint(a)");
  await text.fill("Kabel\nDimmer");
  await text.press("Control+a");
  await button(alex.page, "Liste").click();
  await send(alex.page);
  await message(kim.page, "Dimmer").getByRole("listitem").nth(1).waitFor();
  // In der Übersicht steht nur der Text.
  await nav(kim.page, /^Chat/);
  await row(kim.page, /Stadtfest.*Kabel Dimmer/).waitFor();
}, { serve: serveApp });
