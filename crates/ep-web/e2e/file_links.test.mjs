// Klicktests für die Seite hinter einem Link nach außen, mit dem echten Server.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";

import { OTHER_HOST, assertFitsPhone, button, createProject, heading, scenario, serveApp, setUp } from "./browser.mjs";

// Prüfsumme einer leeren Datei.
const EMPTY = "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262";
const FOLDER = "a".repeat(32);
const INNER = "b".repeat(32);
const PLAN = "c".repeat(32);

/** Ruft die Schnittstelle als angemeldete Person auf. */
const api = (page, method, path, body) => page.evaluate(async ({ method, path, body }) => {
  const headers = { "content-type": "application/json" };
  const answer = await fetch(path, { method, headers, body: JSON.stringify(body) });
  const text = await answer.text();
  if (!answer.ok) throw new Error(`${path}: ${answer.status} ${text}`);
  return text && JSON.parse(text);
}, { method, path, body });

/** Alle gespeicherten Änderungen dieses Browsers, dazu kommen vorher `added`. */
const storedChanges = (page, added = []) => page.evaluate(async (added) => {
  const request = (work) => new Promise((resolve, reject) => {
    work.onsuccess = () => resolve(work.result);
    work.onerror = reject;
  });
  const database = await request(indexedDB.open(`event-planner-${localStorage.getItem("account-id")}`));
  const store = database.transaction("changes", "readwrite").objectStore("changes");
  for (const change of added) await request(store.add(JSON.stringify(change)));
  const changes = await request(store.getAll());
  database.close();
  return changes.map((text) => JSON.parse(text));
}, added);

/**
 * Legt „Licht/Pläne/Lichtplan.pdf“ an und liefert die Kennung des Projekts.
 * Die Änderungen kommen direkt in die Datenbank des Browsers, damit der Test
 * nicht von der Seite für Dateien abhängt.
 */
async function addFiles(page) {
  await createProject(page, { name: "Stadtfest" });
  await page.getByText("Alles ist auf dem Server").waitFor();
  await api(page, "POST", "/api/files/upload", { hash: EMPTY, size: 0 });
  const example = (await storedChanges(page)).find((change) => change.action.set?.value.text === "Stadtfest");
  const { receipt, may_resolve, written_at, ...change } = example;
  await storedChanges(page, [
    [FOLDER, "folder.name", { text: "Licht" }],
    [INNER, "folder.name", { text: "Pläne" }],
    [INNER, "folder.folder", { id: FOLDER }],
    [PLAN, "file.content", { text: `${EMPTY} 0` }],
    [PLAN, "file.name", { text: "Lichtplan.pdf" }],
    [PLAN, "file.folder", { id: INNER }],
  ].map(([object, field, value], number) => ({
    ...change,
    id: `e${number}`.padEnd(32, "0"),
    object,
    action: { set: { field, value } },
    seen: [],
    signature: null,
    confirmed: false,
  })));
  await page.reload();
  // Die Anzeige allein genügt nicht, sie könnte noch vom vorigen Stand sein.
  for (let tries = 0; (await storedChanges(page)).some((change) => !change.receipt); tries += 1) {
    assert.ok(tries < 100, "der Server hat nicht alles bestätigt");
    await page.waitForTimeout(100);
  }
  return change.project;
}

const phone = { serve: serveApp, viewport: { width: 390, height: 844 } };

scenario("Hinter einem Link mit Passwort lassen sich Ordner öffnen und Dateien laden", async ({ open, server, anotherBrowser }) => {
  const kim = await open();
  await setUp(kim, server);
  const project = await addFiles(kim);
  const link = await api(kim, "POST", "/api/files/links", { project, entry: FOLDER, password: "Kabeltrommel" });

  const { context } = await anotherBrowser();
  const guest = await context.newPage();
  await guest.goto(new URL(link.path, server.url).href);
  await assertFitsPhone(guest);
  assert.equal(await guest.getByText("Licht").count(), 0);
  await guest.getByLabel("Passwort").fill("Lampenfieber");
  await guest.keyboard.press("Enter");
  await guest.getByRole("alert").getByText("Das Passwort ist falsch.").waitFor();
  await guest.getByLabel("Passwort").fill("Kabeltrommel");
  await button(guest, "Weiter").click();

  await heading(guest, "Licht").waitFor();
  await assertFitsPhone(guest);
  await guest.getByRole("link", { name: "Öffnen" }).click();
  await heading(guest, "Pläne").waitFor();
  const downloading = guest.waitForEvent("download");
  await guest.getByRole("link", { name: "Laden" }).click();
  const download = await downloading;
  assert.equal(download.suggestedFilename(), "Lichtplan.pdf");
  assert.equal((await readFile(await download.path())).length, 0);
  await guest.getByRole("link", { name: /Zurück zu/ }).click();
  await heading(guest, "Licht").waitFor();

  await api(kim, "DELETE", `/api/files/links/${link.id}`);
  await guest.reload();
  await guest.getByText("Dieser Link gilt nicht.").waitFor();

  assert.match(server.log(), /Einmalcode/);
  for (const secret of [link.path.split("/").at(-1), "Kabeltrommel", "Lampenfieber", "Lichtplan"]) {
    assert.ok(!server.log().includes(secret), secret);
  }
}, phone);

scenario("Ein Link nur mit Anmeldung öffnet sich auch von einer fremden Website aus", async ({ open, context, server, anotherBrowser }) => {
  const kim = await open();
  await setUp(kim, server);
  const project = await addFiles(kim);
  const link = await api(kim, "POST", "/api/files/links", { project, entry: PLAN, needs_sign_in: true });
  const target = new URL(link.path, server.url).href;

  const comeFromOutside = async (context) => {
    const page = await context.newPage();
    const outside = `http://${OTHER_HOST}/`;
    await page.route(outside, (route) => route.fulfill({
      contentType: "text/html",
      body: `<!doctype html><title>Postfach</title><a href="${target}">Zur Datei</a>`,
    }));
    await page.goto(outside);
    await page.getByRole("link", { name: "Zur Datei" }).click();
    return page;
  };

  // Angemeldet kommt Kim ohne weiteren Klick ans Ziel.
  const signedIn = await comeFromOutside(context);
  await signedIn.getByText("Lichtplan.pdf").waitFor();

  const stranger = await comeFromOutside((await anotherBrowser()).context);
  await stranger.getByRole("link", { name: "Anmelden" }).waitFor();
  // Die Seite öffnet sich einmal neu und bleibt dann stehen.
  let loads = 0;
  stranger.on("load", () => { loads += 1; });
  await stranger.waitForTimeout(1000);
  assert.ok(loads <= 1, `${loads} Mal geladen`);
  assert.equal(await stranger.getByText("Lichtplan.pdf").count(), 0);
  await assertFitsPhone(stranger);
}, phone);
