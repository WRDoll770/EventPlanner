// Klicktests für den Hinweis auf ein Update. Die Desktop-App ist nachgebaut. Das
// Update selbst prüft der Klicktest in crates/ep-app.
import assert from "node:assert/strict";

import { assertFitsPhone, button, createProject, heading, nav, openProject, scenario } from "./browser.mjs";

const UPDATE = { release: "0.1.0+1766448000", commit: "5d6e7f8" };

/** Öffnet die Seite wie in der App. `update` ist ihre Antwort auf die Frage danach. */
async function openApp(open, context, update) {
  const id = "0".repeat(31) + "7";
  const known = { entries: [], decisions: [], device: id, author: id, may_resolve: false, resolves_in: {}, names: {}, done: true };
  const answers = { overview: { version: 1, data: 0, place: "local" }, load: known, find_update: update, received: { version: 1, folder: "/Musterordner", files: [] } };
  await context.addInitScript((answers) => {
    window.installs = [];
    window.__TAURI__ = { core: { invoke: (command) => {
      if (command !== "install_update") return Promise.resolve(answers[command]);
      return new Promise((_, reject) => window.installs.push(reject));
    } } };
  }, answers);
  return open();
}

const hint = (page) => page.getByRole("region", { name: "Update der App" });

scenario("Ein Klick auf „Update“ installiert, und bei einem Fehler geht es weiter", async ({ open, context }) => {
  const page = await openApp(open, context, UPDATE);
  await hint(page).getByText("Neue Version (5d6e7f8). Beim Update startet die App neu.").waitFor();
  await assertFitsPhone(page);
  await button(page, "Update").click();
  const dialog = page.getByRole("dialog", { name: "App aktualisieren" });
  await dialog.getByText("Das Update wird geladen und installiert.").waitFor();
  assert.equal(await page.evaluate(() => window.installs.length), 1);
  // Beim Neustart darf keine Eingabe verloren gehen, deshalb bleibt das Fenster offen.
  await page.keyboard.press("Escape");
  assert.ok(await dialog.isVisible());
  assert.equal(await dialog.getByRole("button").count(), 0);
  await assertFitsPhone(page);

  await page.evaluate(() => window.installs[0]("Der Server ist nicht erreichbar."));
  await dialog.getByRole("alert").getByText("Der Server ist nicht erreichbar.").waitFor();
  await button(page, "Noch einmal").click();
  await dialog.getByText("Das Update wird geladen und installiert.").waitFor();
  assert.equal(await page.evaluate(() => window.installs.length), 2);
  await page.evaluate(() => window.installs[1]("Es ist kein Platz mehr frei."));
  await dialog.getByText("Es ist kein Platz mehr frei.").waitFor();
  await button(page, "Schließen").click();
  await dialog.waitFor({ state: "hidden" });
  await hint(page).waitFor();
}, { viewport: { width: 360, height: 740 } });

scenario("Ohne Update und im Browser fehlt der Hinweis", async ({ open, context, anotherBrowser }) => {
  const app = await openApp(open, context, null);
  await app.getByText("Nur auf diesem Rechner").waitFor();
  assert.equal(await hint(app).count(), 0);
  const website = await (await anotherBrowser()).open();
  await website.getByText("Nur in diesem Browser").waitFor();
  assert.equal(await hint(website).count(), 0);
});

scenario("Solange eine Datei hochlädt, die ein Neustart verlöre, ist „Update“ gesperrt", async ({ open, anotherBrowser }) => {
  const website = await open();
  await createProject(website, { name: "Sommerfest" });
  const entries = await website.evaluate(() => new Promise((resolve, reject) => {
    const request = indexedDB.open("event-planner");
    request.onerror = reject;
    request.onsuccess = () => {
      const all = request.result.transaction("changes").objectStore("changes").getAll();
      all.onsuccess = () => { request.result.close(); resolve(all.result); };
    };
  }));

  const app = await anotherBrowser();
  await app.context.addInitScript(({ entries, update }) => {
    const id = "0".repeat(31) + "7";
    const known = { decisions: [], device: id, author: id, may_resolve: false, resolves_in: {}, names: {}, absent: {}, hidden_bookings: "[]", done: true };
    const signed_in = {
      server: "https://planer.example.com", servers: [], is_provisional: false, on_second: [], id, name: "Kim",
      is_admin: true, permissions: [], projects: {}, link: "online", problem: null, temp_server: {
        state: "unused", devices: [], website: { addresses: [], browsers: [] }, bridge: "unused", browser_way: null,
        carried: { shares: [], bytes: 0 }, file_limit: null, chats: [],
      },
    };
    const answers = {
      overview: ({ seen }) => seen !== 1 && { version: 1, data: 0, place: { signed_in } },
      load: () => ({ ...known, entries }),
      load_local: () => ({ ...known, entries: [] }),
      find_update: () => update,
      received: () => ({ version: 1, folder: "/Musterordner", files: [] }),
    };
    // Auf alles andere kommt nie eine Antwort, auch nicht beim Hochladen.
    window.__TAURI__ = { core: { invoke: (command, args) => {
      const answer = answers[command]?.(args);
      return answer ? Promise.resolve(answer) : new Promise(() => {});
    } } };
  }, { entries, update: UPDATE });
  const page = await app.open();
  const update = hint(page).getByRole("button", { name: "Update" });
  await update.waitFor();
  assert.ok(await update.isEnabled());

  // Dateien fürs Projekt liegen auf dem Rechner. Nach dem Neustart geht es weiter.
  await openProject(page, "Sommerfest");
  await page.getByRole("link", { name: "Dateien", exact: true }).click();
  await page.locator('input[type=file][aria-label="Dateien hochladen"]')
    .setInputFiles({ name: "Plan.pdf", mimeType: "application/pdf", buffer: Buffer.from("Plan") });
  const uploads = page.getByRole("list", { name: "Hochladen" }).getByRole("listitem");
  await uploads.getByText("0 Bytes von").or(uploads.getByText("Wird vorbereitet")).waitFor();
  assert.ok(await update.isEnabled());

  await nav(page, "GDTF");
  await heading(page, "GDTF").waitFor();
  await page.locator('input[type=file][aria-label="Dateien hochladen"]')
    .setInputFiles({ name: "Spot.gdtf", mimeType: "application/octet-stream", buffer: Buffer.from("x") });
  await hint(page).getByText("Das geht, sobald unter „Dateien“ und „GDTF“ nichts mehr hochlädt, das nicht auf diesem Rechner gespeichert ist.").waitFor();
  assert.ok(await update.isDisabled());
  await assertFitsPhone(page);

  await button(page, "Schließen: Spot.gdtf").click();
  await hint(page).getByText("Das geht, sobald").waitFor({ state: "detached" });
  await update.click();
  await page.getByRole("dialog", { name: "App aktualisieren" }).waitFor();
}, { viewport: { width: 360, height: 740 } });
