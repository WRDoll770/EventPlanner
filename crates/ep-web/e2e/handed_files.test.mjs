// Klicktests für Dateien ohne Server und ihre Übernahme ins Konto. Die Desktop-App ist
// hier nur nachgestellt. Mit der echten prüft es crates/ep-app.
import assert from "node:assert/strict";

import { assertFitsPhone, button, createProject, nav, openProject, scenario } from "./browser.mjs";

const PHONE = { viewport: { width: 360, height: 740 } };
const files = (page) => page.getByRole("link", { name: "Dateien", exact: true }).click();

/** Das Projekt Sommerfest, wie es die Website gespeichert hat, und seine Kennung. */
async function sommerfest(open) {
  const website = await open();
  await createProject(website, { name: "Sommerfest" });
  await openProject(website, "Sommerfest");
  const project = new URL(website.url()).hash.split("/")[2];
  const entries = await website.evaluate(() => new Promise((resolve, reject) => {
    const request = indexedDB.open("event-planner");
    request.onerror = reject;
    request.onsuccess = () => {
      const all = request.result.transaction("changes").objectStore("changes").getAll();
      all.onsuccess = () => { request.result.close(); resolve(all.result); };
    };
  }));
  return { project, entries };
}

/** `place` ist, womit die App arbeitet, `handed`, was sie ins Konto übernimmt. */
async function openApp(anotherBrowser, { entries, place, handed = [], refusal = null }) {
  const app = await anotherBrowser();
  await app.context.addInitScript(({ entries, place, handed, refusal }) => {
    const id = "0".repeat(31) + "7";
    const known = { decisions: [], device: id, author: id, may_resolve: false, resolves_in: {}, names: {}, absent: {}, hidden_bookings: "[]", done: true };
    const signed_in = {
      server: "https://planer.example.com", servers: [], is_provisional: false, on_second: [], id, name: "Kim",
      is_admin: true, permissions: [], projects: {}, link: "online", problem: null, temp_server: {
        state: "unused", devices: [], website: { addresses: [], browsers: [] }, bridge: "unused", browser_way: null,
        carried: { shares: [], bytes: 0 }, file_limit: null, chats: [],
      },
    };
    const now = { version: 1, files: handed };
    let waiting = [];
    window.calls = [];
    window.show = (files) => {
      Object.assign(now, { files, version: now.version + 1 });
      waiting.forEach((go) => go());
      waiting = [];
    };
    const commands = {
      overview: ({ seen }) => seen !== 1 && { version: 1, data: 0, place: place === "local" ? place : { signed_in } },
      load: () => ({ ...known, entries }),
      load_local: () => ({ ...known, entries: [] }),
      received: () => ({ version: 1, folder: "/Musterordner", files: [] }),
      handed_files: async ({ seen }) => {
        if (seen === now.version) await new Promise((go) => waiting.push(go));
        return structuredClone(now);
      },
      decide_handed_file: (args) => {
        window.calls.push(args);
        if (window.failure) throw window.failure;
      },
      add_file_part: () => { throw refusal; },
    };
    // Auf alles andere kommt nie eine Antwort.
    window.__TAURI__ = { core: { invoke: async (command, args) => {
      const answer = await commands[command]?.(args);
      if (command === "decide_handed_file") return null;
      return answer || new Promise(() => {});
    } } };
  }, { entries, place, handed, refusal });
  return app.open();
}

scenario("Ohne Platz sagt die App das, und die Datei steht noch zur Wahl", async ({ open, anotherBrowser }) => {
  const { entries } = await sommerfest(open);
  const refusal = "Auf diesem Rechner ist zu wenig Platz für diese Datei.";
  const page = await openApp(anotherBrowser, { entries, place: "local", refusal });
  await openProject(page, "Sommerfest");
  await files(page);
  await page.getByText("Deine Dateien liegen nur auf diesem Rechner.").waitFor();
  await page.locator('input[type=file][aria-label="Dateien hinzufügen"]')
    .setInputFiles({ name: "Plan.pdf", mimeType: "application/pdf", buffer: Buffer.from("Plan") });
  const list = page.getByRole("list", { name: "Hinzufügen" });
  await list.getByText(`Nicht hinzugefügt. ${refusal}`).waitFor();
  await button(page, "Noch einmal: Plan.pdf").waitFor();
  assert.equal(await page.getByText("hochgeladen").count(), 0);
  await assertFitsPhone(page);
  await button(page, "Abbrechen: Plan.pdf").click();
  await list.waitFor({ state: "detached" });
}, PHONE);

scenario("Übernommene Dateien zeigen ihren Stand, und die Person entscheidet nach einer Ablehnung", async ({ open, anotherBrowser }) => {
  const { project, entries } = await sommerfest(open);
  const file = (number, name, state) => ({ project, entry: String(number).repeat(32), name, size: 4_000_000, state });
  const film = (state) => file(1, "Film.mov", state);
  const lost = { ...file(3, "Alt.pdf", { failed: "Das Projekt ist gelöscht." }), project: "9".repeat(32) };
  const handed = [film({ sending: 1_000_000 }), file(2, "Plan.pdf", "waiting"), lost];
  const page = await openApp(anotherBrowser, { entries, place: "server", handed });
  // Wessen Projekt fehlt, der steht bei den Projekten.
  const list = page.getByRole("list", { name: "Aus der Zeit ohne Server" });
  await list.getByText("Nicht hochgeladen. Das Projekt ist gelöscht.").waitFor();
  assert.equal(await list.getByRole("listitem").count(), 1);

  await page.evaluate((files) => window.show(files), [film({ failed: "Die Datei ist zu groß." }), handed[1]]);
  await page.getByText("„Film.mov“ ist nicht hochgeladen. Im Projekt unter „Dateien“ steht, warum.").waitFor();
  await openProject(page, "Sommerfest");
  await files(page);
  await list.getByText("Nicht hochgeladen. Die Datei ist zu groß.").waitFor();
  await list.getByText("Wartet", { exact: true }).waitFor();
  await assertFitsPhone(page);
  assert.equal(await button(page, "Noch einmal: Plan.pdf").count(), 0);
  await button(page, "Noch einmal: Film.mov").click();
  await page.waitForFunction(() => window.calls.length === 1);
  // Klappt das Speichern nicht, behauptet die App auch nichts.
  await page.evaluate(() => { window.failure = "Speichern geht gerade nicht."; });
  await button(page, "Nicht übernehmen: Film.mov").click();
  await page.getByText("Speichern geht gerade nicht.").waitFor();
  assert.equal(await page.getByText("bleibt nur auf diesem Rechner").count(), 0);
  await page.evaluate(() => { window.failure = null; });
  await button(page, "Nicht übernehmen: Film.mov").click();
  await page.waitForFunction(() => window.calls.length === 3);
  await page.getByText("„Film.mov“ bleibt nur auf diesem Rechner.").waitFor();
  const entry = "1".repeat(32);
  assert.deepEqual(await page.evaluate(() => window.calls), [true, false, false].map((send) => ({ project, entry, send })));

  await page.evaluate((files) => window.show(files), [film({ sending: 1_000_000 }), file(2, "Plan.pdf", "entered")]);
  await list.getByText("1,0 MB von 4,0 MB").waitFor();
  assert.equal(await list.getByRole("listitem").count(), 1);
  await nav(page, "Projekte");
}, PHONE);
