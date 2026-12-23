// Klicktests für den Plugin-Share mit dem echten Server. Alle Plugins sind erfunden.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { assertFitsPhone, button, createAccount, grant, heading, nav, scenario, serveApp, setUp, signIn } from "./browser.mjs";
import { png } from "./media.mjs";

const PHONE = { width: 390, height: 844 };
const NOTE = /^Das Plugin stammt von einem Nutzer und wurde nicht geprüft\./;

const dialog = (page) => page.getByRole("dialog");
const closed = (page) => dialog(page).waitFor({ state: "detached" });
const file = (name, text = name) => ({ name, mimeType: "application/octet-stream", buffer: Buffer.from(text) });
const picture = (name, color) => ({ name, mimeType: "image/png", buffer: png(320, 180, color) });
const picker = (page, name) => page.locator(`input[type=file][aria-label="${name}"]`);
const versions = (page) => page.getByRole("list", { name: "Versionen", exact: true });
const saveLink = (page, name) => page.getByRole("link", { name: `Herunterladen: ${name}`, exact: true });
const card = (page, name) => page.getByRole("list", { name: "Plugins" }).getByRole("listitem").filter({ hasText: name });
const allSent = (page) => page.getByText("Alles ist auf dem Server").waitFor();
/** Fertig geladene Bilder, denn ein kaputtes hat keine Breite. */
const loaded = (page, count) => page.waitForFunction(
  (count) => [...document.querySelectorAll(".plugin-image img")].filter((image) => image.naturalWidth > 0).length === count,
  count,
);

async function openShare(page) {
  await nav(page, "Plugins");
  await heading(page, "Plugins").waitFor();
}

async function open(page, title) {
  await openShare(page);
  await card(page, title).getByRole("link").click();
  await heading(page, title).waitFor();
}

async function create(page, { title, desk = "grandMA3", description = "", images = [] }) {
  await openShare(page);
  await button(page, "Neues Plugin").click();
  await dialog(page).getByLabel("Titel").fill(title);
  await dialog(page).getByLabel("Pult").fill(desk);
  await dialog(page).getByLabel("Beschreibung").fill(description);
  if (images.length > 0) {
    await picker(page, "Bilder hinzufügen").setInputFiles(images);
    await button(dialog(page), `Bild ${images.length} entfernen`).waitFor();
  }
  await button(dialog(page), "Anlegen").click();
  await heading(page, title).waitFor();
  await closed(page);
}

async function fillVersion(page, { number, notes = "", files }) {
  await button(page, "Version hochladen").click();
  await dialog(page).getByLabel("Versionsnummer").fill(number);
  await dialog(page).getByLabel("Passende Software des Pults").fill("2.1 oder neuer");
  await dialog(page).getByLabel("Was ist neu?").fill(notes);
  await picker(page, "Dateien auswählen").setInputFiles(files);
}

const send = (page) => dialog(page).getByRole("button", { name: /hochladen$/ }).last().click();

async function addVersion(page, version) {
  await fillVersion(page, version);
  await send(page);
  await closed(page);
  await versions(page).getByText(`Version ${version.number}`, { exact: true }).waitFor();
}

async function download(page, name) {
  const [started] = await Promise.all([page.waitForEvent("download"), saveLink(page, name).click()]);
  return { name: started.suggestedFilename(), content: await readFile(await started.path()) };
}

/** Kim ist als Admin angemeldet. */
async function start({ open, server }) {
  const page = await open();
  await setUp(page, server);
  return page;
}

scenario("Anlegen, Versionen hochladen, herunterladen, löschen und zurückholen", async (tools) => {
  const page = await start(tools);
  await openShare(page);
  await page.getByRole("heading", { name: "Noch kein Plugin" }).waitFor();
  await create(page, {
    title: "Farbkreis",
    description: "Legt Farben an.\nAufruf über das Menü.",
    images: [picture("Menü.png", [40, 120, 160]), picture("Ergebnis.png", [160, 60, 40])],
  });
  await loaded(page, 2);
  await page.getByText("Noch keine Version.").waitFor();
  assert.equal(await page.getByText(NOTE).count(), 0);

  const files = [file("Farbkreis.xml", "<GMA3/>"), file("Farbkreis.lua", "return 1")];
  await fillVersion(page, { number: "v1.0", notes: "Erste Version", files });
  await send(page);
  await closed(page);
  const first = versions(page).getByRole("listitem").filter({ hasText: "Version 1.0" }).first();
  await first.getByText("Erste Version").waitFor();
  await first.getByText("Für grandMA3, Software: 2.1 oder neuer").waitFor();
  await page.getByText(NOTE).waitFor();
  const all = await download(page, "Version 1.0");
  assert.equal(all.name, "Farbkreis 1.0.zip");
  assert.equal(all.content.subarray(0, 2).toString(), "PK");
  await first.getByText("2 Dateien, 15 Bytes").click();
  const lua = await download(page, "Farbkreis.lua, Version 1.0");
  assert.deepEqual([lua.name, lua.content.toString()], ["Farbkreis.lua", "return 1"]);

  await addVersion(page, { number: "1.1", files: [file("Farbkreis.lua", "return 2")] });
  await versions(page).getByRole("listitem").first().getByText("Neueste Version").waitFor();
  assert.match(await versions(page).getByRole("listitem").first().innerText(), /Version 1\.1/);
  // Eine einzelne Datei kommt ohne Archiv.
  const only = await download(page, "Version 1.1");
  assert.deepEqual([only.name, only.content.toString()], ["Farbkreis.lua", "return 2"]);

  await button(page, "Löschen: Version 1.1").click();
  await dialog(page).getByText("Sie verschwindet für alle. Ihre Nummer bleibt vergeben.").waitFor();
  await button(dialog(page), "Löschen").click();
  await saveLink(page, "Version 1.1").waitFor({ state: "detached" });
  await page.getByText("1 gelöschte Version").click();
  await button(page, "Wiederherstellen: Version 1.1").click();
  await saveLink(page, "Version 1.1").waitFor();

  await openShare(page);
  await card(page, "Farbkreis").getByText("Version 1.1").waitFor();
  await loaded(page, 1);
}, { serve: serveApp });

scenario("Was nicht geht, steht vor dem Hochladen da", async (tools) => {
  const page = await start(tools);
  await openShare(page);
  await button(page, "Neues Plugin").click();
  await button(dialog(page), "Anlegen").click();
  await dialog(page).getByText("Bitte gib einen Titel ein.").waitFor();
  await dialog(page).getByText("Bitte gib an, für welches Pult das Plugin ist.").waitFor();
  await picker(page, "Bilder hinzufügen").setInputFiles(file("Text.png"));
  await dialog(page).getByText("„Text.png“ ist kein Bild im Format PNG, JPEG oder WebP.").waitFor();
  await dialog(page).getByLabel("Titel").fill("Makros");
  await dialog(page).getByLabel("Pult").fill("grandMA3");
  await button(dialog(page), "Anlegen").click();
  await heading(page, "Makros").waitFor();
  await page.getByText("Kein Bild", { exact: true }).waitFor();
  await addVersion(page, { number: "1.0", files: [file("Makro.lua")] });

  // Ab hier darf nichts mehr zum Server gehen.
  const sent = [];
  page.on("request", (request) => request.url().includes("api/files/upload") && sent.push(request.url()));
  await fillVersion(page, { number: "V1.0", files: [file("Neu.lua")] });
  await send(page);
  await dialog(page).getByText("Diese Versionsnummer gab es bei diesem Plugin schon. Bitte nimm eine neue.").waitFor();
  await dialog(page).getByLabel("Versionsnummer").fill("neu");
  await send(page);
  await dialog(page).getByText(/^Bitte gib eine Versionsnummer wie 1\.2\.0 ein\./).waitFor();
  await picker(page, "Dateien auswählen").setInputFiles([file("aux.lua")]);
  await dialog(page).getByText(/^Der Dateiname „aux\.lua“ funktioniert nicht auf jedem Computer\./).waitFor();
  await button(dialog(page), "Entfernen: aux.lua").click();
  await picker(page, "Dateien auswählen").setInputFiles([file("NEU.lua", "anders")]);
  await dialog(page).getByText("Der Dateiname „NEU.lua“ kommt doppelt vor.").waitFor();
  assert.deepEqual(sent, []);
  await button(dialog(page), "Entfernen: NEU.lua").click();
  await dialog(page).getByLabel("Versionsnummer").fill("1.1");
  await send(page);
  await saveLink(page, "Version 1.1").waitFor();
}, { serve: serveApp });

scenario("Suchen nach Titel, Pult und Beschreibung", async (tools) => {
  const page = await start(tools);
  await create(page, { title: "Farbkreis", description: "Legt Paletten an" });
  await create(page, { title: "Zeitplan", desk: "Beispielpult" });
  await openShare(page);
  const search = page.getByRole("searchbox", { name: "Plugins durchsuchen" });
  for (const [query, found, missing] of [["PALETTEN", "Farbkreis", "Zeitplan"], ["beispielpult zeit", "Zeitplan", "Farbkreis"]]) {
    await search.fill(query);
    await card(page, missing).waitFor({ state: "detached" });
    await card(page, found).waitFor();
  }
  await search.fill("gibt es nicht");
  await page.getByText("Kein Plugin passt dazu.").waitFor();
}, { serve: serveApp });

scenario("Jedes Recht einzeln, gleichzeitig ändern, löschen und wiederherstellen", async (tools) => {
  const kim = await start(tools);
  await createAccount(kim, "Alex");
  await create(kim, { title: "Farbkreis", images: [picture("Menü.png", [40, 120, 160])] });
  await addVersion(kim, { number: "1.0", files: [file("Farbkreis.lua")] });

  const { open: openAlex, context } = await tools.anotherBrowser();
  const alex = await openAlex();
  await signIn(alex, "Alex");
  await open(alex, "Farbkreis");
  await loaded(alex, 1);
  await saveLink(alex, "Version 1.0").waitFor();
  await alex.getByText("Zum Ändern fehlt dir das Recht „Plugins schreiben“.").waitFor();
  for (const name of ["Bearbeiten", "Löschen", "Version hochladen", "Löschen: Version 1.0"]) {
    assert.equal(await button(alex, name).count(), 0, name);
  }

  await grant(kim, "Alex", "write_plugins");
  await button(alex, "Bearbeiten").click();
  await dialog(alex).getByLabel("Beschreibung").fill("Von Alex");
  await dialog(alex).getByLabel("Pult").fill("grandMA2");
  await button(kim, "Bearbeiten").click();
  await dialog(kim).getByLabel("Pult").fill("Beispielpult");
  await button(dialog(kim), "Speichern").click();
  await alex.getByText("Für Beispielpult, Software: 2.1 oder neuer").waitFor();
  await button(dialog(alex), "Speichern").click();
  await dialog(alex).getByText(/^Noch nicht gespeichert, .* Pult: „Beispielpult“\./).waitFor();
  await button(dialog(alex), "Speichern").click();
  await kim.getByText("Für grandMA2, Software: 2.1 oder neuer").waitFor();
  await kim.getByText("Von Alex").waitFor();

  // Wer etwas ändert, das inzwischen gelöscht ist, erfährt es. Kim könnte den Konflikt
  // als Admin entscheiden, darum löscht jemand ohne dieses Recht.
  await createAccount(kim, "Robin", ["read_plugins", "delete_plugins"]);
  const robin = await (await tools.anotherBrowser()).open();
  await signIn(robin, "Robin");
  await open(robin, "Farbkreis");
  await allSent(alex);
  await context.setOffline(true);
  await alex.getByText(/^Du bist offline\. Hochladen, Herunterladen und Bilder/).waitFor();
  await button(alex, "Bearbeiten").click();
  await dialog(alex).getByLabel("Beschreibung").fill("Offline geändert");
  await button(dialog(alex), "Speichern").click();
  await closed(alex);
  await button(robin, "Löschen").click();
  await dialog(robin).getByText("Es verschwindet für alle mit seiner Version.").waitFor();
  await button(dialog(robin), "Löschen").click();
  await robin.getByRole("heading", { name: "Noch kein Plugin" }).waitFor();
  await allSent(robin);
  await context.setOffline(false);
  const hint = alex.getByRole("region", { name: "Inzwischen gelöscht" });
  await hint.getByRole("listitem").filter({ hasText: "Farbkreis" }).getByText("Plugin", { exact: true }).waitFor();
  await button(hint, "Verstanden: Farbkreis").click();
  await hint.waitFor({ state: "detached" });
  await allSent(alex);

  await grant(kim, "Alex", "write_plugins", false);
  await nav(alex, "Gelöschtes");
  await alex.getByText("Plugin für grandMA2").waitFor();
  await button(alex, "Wiederherstellen: Farbkreis").waitFor({ state: "detached" });
  await nav(kim, "Gelöschtes");
  await button(kim, "Wiederherstellen: Farbkreis").click();
  await open(alex, "Farbkreis");
  await alex.getByText("Offline geändert").waitFor();
  await saveLink(alex, "Version 1.0").waitFor();

  await grant(kim, "Alex", "download_files", false);
  await alex.reload();
  await alex.getByText("Zum Herunterladen fehlt dir das Recht „Dateien herunterladen“.").waitFor();
  assert.equal(await saveLink(alex, "Version 1.0").count(), 0);
  // Bilder zeigt die Seite trotzdem.
  await loaded(alex, 1);
}, { serve: serveApp });

scenario("Plugins auf dem Handy und ohne Verbindung", async (tools) => {
  const page = await start(tools);
  const title = "Ein ziemlich langer Titel mit Vielenzusammengesetztenwörternundzusätzen";
  await create(page, { title, images: [picture("a.png", [40, 120, 160]), picture("b.png", [160, 60, 40])] });
  const long = "Eine_Datei_mit_einem_ziemlich_langen_Namen_ohne_Leerzeichen.lua";
  await fillVersion(page, { number: "1.0", notes: "Erste Version", files: [file(long), file("Kurz.xml")] });
  await assertFitsPhone(page);
  await send(page);
  await saveLink(page, "Version 1.0").waitFor();
  await page.getByText(/^2 Dateien, /).click();
  await loaded(page, 2);
  await assertFitsPhone(page);
  await button(page, "Bild 1 von 2 groß zeigen").click();
  await dialog(page).getByRole("img", { name: "Bild 1 von 2" }).waitFor();
  await button(dialog(page), "Schließen").click();

  await button(page, "Bearbeiten").click();
  await button(dialog(page), "Bild 2 nach vorn").click();
  await button(dialog(page), "Bild 2 entfernen").click();
  await assertFitsPhone(page);
  await button(dialog(page), "Speichern").click();
  await closed(page);
  await loaded(page, 1);
  await allSent(page);

  await tools.context.setOffline(true);
  await page.getByText(/^Du bist offline\. Hochladen, Herunterladen und Bilder/).waitFor();
  assert.ok(await button(page, "Version hochladen").isDisabled());
  assert.ok(await button(page, "Herunterladen: Version 1.0").isDisabled());
  await button(page, "Bearbeiten").click();
  await dialog(page).getByText("Bilder hinzufügen geht nur mit Verbindung zum Server.").waitFor();
  await dialog(page).getByLabel("Pult").fill("Beispielpult");
  await button(dialog(page), "Speichern").click();
  await page.getByText("Für Beispielpult, Software: 2.1 oder neuer").waitFor();
  await openShare(page);
  await card(page, title).getByText("Beispielpult").waitFor();
  await assertFitsPhone(page);
  await tools.context.setOffline(false);
  await loaded(page, 1);
  await allSent(page);
}, { serve: serveApp, viewport: PHONE });

scenario("Hochladen geht nach einer Unterbrechung von selbst weiter und lässt sich abbrechen", async (tools) => {
  const page = await start(tools);
  await create(page, { title: "Farbkreis" });
  let isBlocked = true;
  await tools.context.route("**/api/files/upload?*", (route) => (isBlocked ? route.abort() : route.continue()));
  const big = { name: "Farbkreis.lua", mimeType: "text/plain", buffer: Buffer.alloc(3_000_000, "x") };
  await fillVersion(page, { number: "1.0", files: [big] });
  await send(page);
  await dialog(page).getByRole("progressbar", { name: "Hochladen" }).waitFor();
  await button(dialog(page), "Abbrechen").click();
  await closed(page);

  await fillVersion(page, { number: "1.0", files: [big] });
  await send(page);
  await dialog(page).getByText("0 Bytes von 3,0 MB").waitFor();
  isBlocked = false;
  await saveLink(page, "Version 1.0").waitFor({ timeout: 30_000 });
  assert.ok((await download(page, "Version 1.0")).content.equals(big.buffer));
  assert.equal(await versions(page).getByRole("listitem").count(), 1);
}, { serve: serveApp });
