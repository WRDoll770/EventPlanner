// Klicktests für den temporären Server. Die Desktop-App ist hier nachgestellt, mit
// der echten läuft das Festlegen im Klicktest von ep-app.
import assert from "node:assert/strict";

import { assertFitsPhone, button, createAccount, createProject, heading, nav, openProject, scenario, serveApp, setUp, signIn } from "./browser.mjs";

const KIM = `${"0".repeat(31)}7`;
const PC = "1".repeat(32);
const ALEX = "2".repeat(32);
const ZOE = "3".repeat(32);
const status = (page) => page.locator(".storage b");
const row = (page, name) => page.locator(".person", { hasText: name });

/** Projekte so, wie sie im Speicher liegen. */
async function storedProjects(open, names) {
  const website = await open();
  for (const name of names) {
    await nav(website, "Projekte");
    await createProject(website, { name });
  }
  return website.evaluate(() => new Promise((resolve, reject) => {
    const request = indexedDB.open("event-planner");
    request.onerror = reject;
    request.onsuccess = () => {
      const all = request.result.transaction("changes").objectStore("changes").getAll();
      all.onsuccess = () => { request.result.close(); resolve(all.result); };
    };
  }));
}

/**
 * Öffnet die Seite so wie im Fenster der App. `change` ändert, was die App meldet:
 * `link`, `is_admin`, `state` und `devices`. `calls` sind die Aufrufe der Seite.
 */
async function openApp(anotherBrowser, { entries = [], ...start }) {
  const app = await anotherBrowser();
  await app.context.addInitScript(({ entries, start, KIM, PC }) => {
    const now = { version: 1, link: "online", is_admin: false, state: "unused", devices: [], ...start };
    const calls = [];
    const server = { devices: [], chosen: null };
    let waiting = [];
    const change = (new_) => {
      Object.assign(now, new_, { version: now.version + 1 });
      waiting.forEach((go) => go());
      waiting = [];
    };
    const decided = { accept: "accepted", reject: "rejected", block: "blocked", unblock: "rejected" };
    const commands = {
      overview: async ({ seen }) => {
        if (seen === now.version) await new Promise((go) => waiting.push(go));
        const { version, link, is_admin, state, devices } = now;
        const temp_server = { state, devices };
        const signed_in = { server: "https://planer.example.com", servers: [], is_provisional: false, on_second: [], id: KIM, name: "Kim", is_admin, permissions: ["read_projects"], link, problem: null, temp_server };
        return { version, data: 0, place: { signed_in } };
      },
      load: async () => ({ entries, decisions: [], device: PC, author: KIM, may_resolve: false, names: {}, absent: {}, done: true }),
      load_local: async () => ({ entries: [], decisions: [], device: PC, author: KIM, may_resolve: false, names: {}, absent: {}, done: true }),
      // Beim Teilen tut sich hier nie etwas.
      shares: () => new Promise(() => {}),
      request: async ({ request: { method, path, body } }) => {
        if (path !== "api/temp-server") return { status: 500, body: null };
        if (method === "GET") return { status: 200, body: JSON.stringify(server) };
        server.chosen = method === "PUT" ? { ...JSON.parse(body), is_signed_in: true } : null;
        return { status: 204, body: null };
      },
      decide_device: async ({ device, decision }) => {
        if (window.fails) throw window.fails;
        change({ devices: now.devices.map((one) => (one.id === device ? { ...one, state: decided[decision] } : one)) });
        return null;
      },
      kick_all_devices: async () => {
        change({ devices: now.devices.filter((one) => one.state === "blocked") });
        return null;
      },
      ask_temp_server: async () => {
        change({ state: "waiting" });
        return null;
      },
    };
    Object.assign(window, { change, calls, server });
    window.__TAURI__ = {
      core: {
        invoke: (command, args) => {
          calls.push(command);
          return commands[command] ? commands[command](args) : Promise.reject(`${command} fehlt`);
        },
      },
    };
  }, { entries, start, KIM, PC });
  const page = await app.open();
  await heading(page, "Projekte").waitFor();
  return page;
}

const change = (page, now) => page.evaluate((now) => window.change(now), now);

scenario("Auf der Website finden Admins die Seite, andere sehen sie nicht", async ({ open, server, anotherBrowser }) => {
  const page = await open();
  await setUp(page, server);
  await createAccount(page, "Alex");
  await nav(page, "Personen");
  await page.getByRole("link", { name: "Temporärer Server" }).click();
  await heading(page, "Temporärer Server").waitFor();
  await page.getByText("Noch ist kein PC festgelegt.").waitFor();
  await page.getByText("Noch hat sich keine Desktop-App gemeldet.").waitFor();
  await button(page, "Speichern").click();
  await page.getByText("Wähl einen PC aus.").waitFor();
  await assertFitsPhone(page);

  const alex = await (await anotherBrowser()).open("#/temporaerer-server");
  await signIn(alex, "Alex");
  await alex.getByText("Welcher PC einspringt, legen nur Admins fest.").waitFor();
  assert.equal(await button(alex, "Speichern").count(), 0);
}, { serve: serveApp, viewport: { width: 360, height: 740 } });

scenario("Admin legt PC und Projekte fest und ändert es wieder", async ({ open, anotherBrowser }) => {
  const entries = await storedProjects(open, ["Sommerfest", "Winterklang"]);
  const page = await openApp(anotherBrowser, { entries, is_admin: true });
  await nav(page, "Personen");
  await page.getByRole("link", { name: "Temporärer Server" }).click();
  await page.getByText("Noch hat sich keine Desktop-App gemeldet.").waitFor();
  await page.evaluate(([own, other]) => {
    window.server.devices = [
      { id: own, account: own, name: "Kim", last_seen: 1766400000000 },
      { id: other, account: other, name: "Alex", last_seen: 1766400000000 },
    ];
  }, [PC, ALEX]);
  await button(page, "Liste aktualisieren").click();
  await page.getByRole("radio", { name: "PC von Kim (dieser PC)" }).click();
  await button(page, "Speichern").click();
  await page.getByText("Wähl mindestens ein Projekt aus.").waitFor();
  await page.getByRole("checkbox", { name: "Sommerfest" }).click();
  // Ein kurzer Aussetzer verwirft nichts.
  await change(page, { link: "offline" });
  await page.getByText("legst du nur mit Verbindung zum Hauptserver fest").waitFor();
  await change(page, { link: "online" });
  await page.getByRole("checkbox", { name: "Sommerfest", checked: true }).waitFor();
  assert.equal(await page.getByRole("checkbox", { name: "Winterklang" }).isChecked(), false);
  await button(page, "Speichern").click();
  await page.getByText("Der PC von Kim ist festgelegt.").waitFor();
  const chosen = await page.evaluate(() => window.server.chosen);
  assert.equal(chosen.device, PC);
  assert.equal(chosen.projects.length, 1);
  await assertFitsPhone(page);

  // Ein gelöschtes Projekt bleibt ausgewählt, und die Seite sagt das.
  await page.evaluate((other) => {
    window.server.chosen = { device: other, projects: [...window.server.chosen.projects, "9".repeat(32)], is_signed_in: false };
  }, ALEX);
  await button(page, "Liste aktualisieren").click();
  await page.getByText("Der PC von Alex ist festgelegt, aber dort ist niemand mehr angemeldet.").waitFor();
  await page.getByText("Dazu 1 ausgewähltes Projekt").waitFor();
  await button(page, "Alle auswählen").click();
  await button(page, "Speichern").click();
  await page.getByText("Der PC von Alex ist festgelegt. Damit").waitFor();
  assert.equal(await page.evaluate(() => window.server.chosen.projects.length), 3);

  await button(page, "Keinen PC mehr einspringen lassen").click();
  await page.getByText("Noch ist kein PC festgelegt.").waitFor();
  assert.equal(await page.evaluate(() => window.server.chosen), null);
  assert.equal(await page.getByRole("radio", { checked: true }).count(), 0);
}, { viewport: { width: 360, height: 740 } });

scenario("Am PC Geräte hereinlassen, sperren und rauswerfen, auch ohne Admin-Rechte", async ({ anotherBrowser }) => {
  const page = await openApp(anotherBrowser, { link: "offline" });
  assert.equal(await status(page).textContent(), "Offline");
  assert.equal(await page.getByRole("link", { name: /Temporärer Server/ }).count(), 0);
  await change(page, { state: "hosting" });
  await page.getByText("Dieser PC ist der temporäre Server").waitFor();
  await change(page, {
    devices: [
      { id: ALEX, name: "Alex", state: "requested" },
      { id: ZOE, name: "Zoe", state: "requested" },
    ],
  });
  await page.getByText("2 Geräte möchten über diesen PC weiterarbeiten.").waitFor();
  await page.getByRole("link", { name: "Temporärer Server (2)" }).waitFor();
  await page.getByRole("link", { name: "Ansehen" }).click();
  await heading(page, "Temporärer Server").waitFor();
  // Hier stehen die Anfragen schon, der Hinweis darauf ist weg.
  assert.equal(await page.getByText("2 Geräte möchten").count(), 0);
  await assertFitsPhone(page);

  await button(page, "Hereinlassen: Alex").click();
  await row(page, "Alex").getByText("Darf herein").waitFor();
  // Der Tastaturfokus bleibt beim Gerät, auch wenn die Zeile nach unten wandert.
  await page.locator(".person:focus", { hasText: "Alex" }).waitFor();
  assert.deepEqual(await page.locator(".person h3").allTextContents(), ["Zoe", "Alex"]);
  await page.getByRole("link", { name: "Temporärer Server (1)" }).waitFor();
  await button(page, "Sperren: Zoe").click();
  await row(page, "Zoe").getByText("Gesperrt").waitFor();
  await page.getByRole("link", { name: "Temporärer Server", exact: true }).waitFor();
  assert.equal(await button(page, "Hereinlassen: Zoe").count(), 0);

  await page.evaluate(() => { window.fails = "Die Festplatte ist voll."; });
  await button(page, "Entsperren: Zoe").click();
  await page.getByText("Das hat nicht ganz geklappt. Die Festplatte ist voll.").waitFor();
  await page.evaluate(() => { window.fails = null; });
  await button(page, "Entsperren: Zoe").click();
  await row(page, "Zoe").getByText("darf noch einmal anfragen").waitFor();

  await button(page, "Alle rauswerfen").click();
  await button(page, "Abbrechen").click();
  await row(page, "Alex").waitFor();
  await button(page, "Alle rauswerfen").click();
  await page.getByRole("dialog").getByRole("button", { name: "Alle rauswerfen" }).click();
  await page.getByText("Noch hat kein Gerät angefragt.").waitFor();
  assert.equal(await button(page, "Speichern").count(), 0);
}, { viewport: { width: 360, height: 740 } });

scenario("Die Anzeige sagt, womit man verbunden ist, und fragt auf Wunsch noch einmal", async ({ open, anotherBrowser }) => {
  const entries = await storedProjects(open, ["Sommerfest"]);
  const page = await openApp(anotherBrowser, { entries, link: "offline", state: "searching" });
  const shows = (text) => page.locator(".storage b", { hasText: text }).waitFor();
  await shows("Offline, sucht den temporären Server");
  await change(page, { state: "waiting" });
  await shows("Offline, wartet auf Einlass");
  await page.getByText("Jemand muss dich dort noch hereinlassen.").waitFor();
  await change(page, { state: { refused: "Dieses Gerät wurde abgelehnt." } });
  await shows("Offline, nicht eingelassen");
  await page.getByText("Dieses Gerät wurde abgelehnt. Du kannst allein weiterarbeiten").waitFor();
  await button(page, "Noch einmal anfragen").click();
  await shows("Offline, wartet auf Einlass");
  assert.ok((await page.evaluate(() => window.calls)).includes("ask_temp_server"));

  await change(page, { state: "connected" });
  await shows("Über den temporären Server verbunden");
  await page.getByText("Was heißt das?").click();
  await page.getByText("Endgültig bestätigt es erst der Hauptserver").waitFor();
  // Die App versucht den Hauptserver weiter, die Anzeige flackert dabei nicht.
  await change(page, { link: "connecting" });
  await page.waitForTimeout(200);
  assert.equal(await status(page).textContent(), "Über den temporären Server verbunden");
  await openProject(page, "Sommerfest");
  await assertFitsPhone(page);

  await change(page, { link: "online" });
  await shows("Verbunden");
  await page.getByText("Was heißt das?").waitFor({ state: "detached" });
  await change(page, { link: "offline", state: { failed: "Der Ausweis ist abgelaufen" } });
  await page.getByText("Der temporäre Server klappt gerade nicht. Der Ausweis ist abgelaufen. Die App versucht es weiter.").waitFor();
}, { viewport: { width: 360, height: 740 } });
