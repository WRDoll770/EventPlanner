// Klicktests für den Hinweis auf ein Update. Die Desktop-App ist nachgebaut. Das
// Update selbst prüft der Klicktest in crates/ep-app.
import assert from "node:assert/strict";

import { assertFitsPhone, button, scenario } from "./browser.mjs";

const UPDATE = { release: "0.1.0+1766448000", commit: "5d6e7f8" };

/** Öffnet die Seite wie in der App. `update` ist ihre Antwort auf die Frage danach. */
async function openApp(open, context, update) {
  const id = "0".repeat(31) + "7";
  const known = { entries: [], decisions: [], device: id, author: id, may_resolve: false, names: {}, done: true };
  const answers = { overview: { version: 1, data: 0, place: "local" }, load: known, find_update: update };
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
