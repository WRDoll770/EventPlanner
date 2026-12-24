// Klicktests für die Wahl des Servers in der Desktop-App. Sie ist hier nur nachgestellt.
import assert from "node:assert/strict";

import { button, heading, scenario } from "./browser.mjs";

const SERVER = "https://planer.example.com";

/** Öffnet die Seite wie die Desktop-App ohne Server. Speichern dauert, bis der Test `finishSaving` aufruft. */
async function openApp(anotherBrowser) {
  const app = await anotherBrowser();
  await app.context.addInitScript(() => {
    const id = "0".repeat(31) + "7";
    const nothing = { entries: [], decisions: [], device: id, author: id, may_resolve: true, resolves_in: {}, names: {}, absent: {}, hidden_bookings: "[]", done: true };
    const never = new Promise(() => {});
    let place = "local";
    window.connected = [];
    const commands = {
      overview: ({ seen }) => (seen === 1 ? never : { version: 1, data: 0, place }),
      load: () => nothing,
      load_local: () => nothing,
      write: () => new Promise((resolve) => (window.finishSaving = () => resolve(nothing))),
      received: ({ seen }) => (seen === 1 ? never : { version: 1, folder: "/Musterordner", files: [] }),
      find_update: () => null,
      connect: ({ address }) => {
        window.connected.push(address);
        place = { signed_out: { server: address, servers: [] } };
        return null;
      },
      request: ({ request: { path } }) => (path === "api/server"
        ? { status: 200, body: JSON.stringify({ is_set_up: false, has_oidc: false }) }
        : { status: 401, body: null }),
    };
    window.__TAURI__ = { core: { invoke: async (command, args) => {
      if (!commands[command]) throw `${command} fehlt`;
      return commands[command](args);
    } } };
  });
  return app.open();
}

/** Wechselt zur Wahl des Servers, während die App noch speichert. */
async function leaveWhileSaving(page) {
  await button(page, "Neues Projekt").click();
  await page.getByLabel("Name", { exact: true }).fill("Sommerfest");
  await page.getByLabel("Von, mit Aufbau").fill("2027-01-14");
  await page.getByLabel("Bis, mit Abbau").fill("2027-01-18");
  await button(page, "Anlegen").click();
  await page.waitForFunction(() => window.finishSaving);
  // Das offene Fenster hält echte Klicks ab. Bei Seiten ohne Fenster geht es genauso.
  await page.getByRole("button", { name: "Mit Server verbinden", includeHidden: true }).evaluate((found) => found.click());
  await heading(page, "Mit oder ohne Server arbeiten?").waitFor();
  await page.getByLabel("Adresse des Servers").fill(SERVER);
}

scenario("Wird das Speichern bei der Wahl des Servers fertig, geht der Klick nicht verloren", async ({ anotherBrowser }) => {
  // Entscheidend ist, was im selben Augenblick zuerst drankommt. Darum alle Reihenfolgen.
  for (let steps = 0; steps < 12; steps += 1) {
    const page = await openApp(anotherBrowser);
    await leaveWhileSaving(page);
    await page.evaluate(async (steps) => {
      window.finishSaving();
      for (let step = 0; step < steps; step += 1) await null;
      document.querySelector("form button").click();
    }, steps);
    await heading(page, "Server einrichten").waitFor().catch(() => assert.fail(`Nach ${steps} Schritten bleibt die Seite stehen`));
    assert.deepEqual(await page.evaluate(() => window.connected), [SERVER]);
    await page.context().close();
  }
});
