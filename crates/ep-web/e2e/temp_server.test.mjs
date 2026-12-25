// Klicktests für den temporären Server. Die Desktop-App ist hier nachgestellt, mit
// der echten läuft das Festlegen im Klicktest von ep-app.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { createServer } from "node:http";

import { DIST, OTHER_HOST, assertFitsPhone, button, createAccount, createProject, heading, nav, openProject, policyFor, scenario, serveApp, setUp, signIn } from "./browser.mjs";
import { photo } from "./media.mjs";
import { gdtfFile } from "./mvr.mjs";

const KIM = `${"0".repeat(31)}7`;
const PC = "1".repeat(32);
const ALEX = "2".repeat(32);
const ZOE = "3".repeat(32);
// Zu diesem festen Platz gehören alle Nachrichten.
const CHAT = `${"0".repeat(31)}2`;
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
 * `link`, `is_admin`, `permissions`, `state`, `devices`, `addresses`, `browsers`, `bridge`, `carried`, `file_limit`, `chats`, `has_material_and_wiki`, `direct_messages`, `files`, `new_files`, `chat_files`, `direct_files`, `has_libraries`, `is_pc_full` und mit `data` neue Einträge. `calls` sind die Aufrufe der Seite.
 */
async function openApp(anotherBrowser, { entries = [], ...start }) {
  const app = await anotherBrowser();
  await app.context.addInitScript(({ entries, start, KIM, PC }) => {
    const now = { version: 1, link: "online", is_admin: false, permissions: ["read_projects"], state: "unused", devices: [], addresses: [], browsers: [], bridge: "unused", browser_way: null, carried: { shares: [], bytes: 0 }, file_limit: null, chats: [], has_material_and_wiki: false, direct_messages: [], files: [], new_files: [], chat_files: [], direct_files: [], has_libraries: false, is_pc_full: false, data: 0, ...start };
    const calls = [];
    const sizes = [];
    const server = { devices: [], chosen: null };
    let waiting = [];
    const change = (new_) => {
      Object.assign(now, new_, { version: now.version + 1 });
      waiting.forEach((go) => go());
      waiting = [];
    };
    const decided = { accept: "accepted", accept_once: "accepted_once", reject: "rejected", block: "blocked", unblock: "rejected" };
    const commands = {
      overview: async ({ seen }) => {
        if (seen === now.version) await new Promise((go) => waiting.push(go));
        const { version, link, is_admin, state, devices, addresses, browsers, bridge, browser_way, carried, permissions, file_limit, chats, has_material_and_wiki, direct_messages, files, new_files, chat_files, direct_files, has_libraries, is_pc_full, data } = now;
        const temp_server = { state, devices, website: { addresses, browsers }, bridge, browser_way, carried, file_limit, chats, has_material_and_wiki, direct_messages, files, new_files, chat_files, direct_files, has_libraries, is_pc_full };
        const signed_in = { server: "https://planer.example.com", servers: [], is_provisional: false, on_second: [], id: KIM, name: "Kim", is_admin, permissions, projects: {}, link, problem: null, temp_server };
        return { version, data, place: { signed_in } };
      },
      load: async () => ({ entries, decisions: [], device: PC, author: KIM, may_resolve: false, resolves_in: {}, names: {}, absent: {}, hidden_bookings: "[]", done: true }),
      load_local: async () => ({ entries: [], decisions: [], device: PC, author: KIM, may_resolve: false, resolves_in: {}, names: {}, absent: {}, hidden_bookings: "[]", done: true }),
      // Beim Teilen tut sich hier nie etwas.
      shares: () => new Promise(() => {}),
      received: () => new Promise(() => {}),
      request: async ({ request: { method, path, body } }) => {
        if (path === "api/files/upload") {
          sizes.push(JSON.parse(body).size);
          return { status: 200, body: JSON.stringify({ state: "receiving", received: 0, max_part: 99_000_000 }) };
        }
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
      decide_browser: async ({ browser, decision }) => {
        change({ browsers: now.browsers.map((one) => (one.id === browser ? { ...one, state: decided[decision] } : one)) });
        return null;
      },
      kick_all_devices: async () => {
        change({ browsers: [], devices: now.devices.filter((one) => one.state === "blocked") });
        return null;
      },
      allow_bridge: async ({ allowed }) => {
        if (window.fails) throw window.fails;
        // Der festgelegte PC fragt niemanden, bevor er weiterreicht.
        const isPc = now.bridge === "closed" || now.bridge.serving;
        const [yes, no] = isPc ? ["unused", "closed"] : ["waiting", "declined"];
        change({ bridge: allowed ? yes : no });
        return null;
      },
      allow_share: async ({ device, share, allowed }) => {
        if (window.fails) throw window.fails;
        const answered = (one) => (one.device === device && one.id === share ? { ...one, allowed } : one);
        change({ carried: { ...now.carried, shares: now.carried.shares.map(answered) } });
        return null;
      },
      allow_browser_way: async ({ allowed }) => {
        if (window.fails) throw window.fails;
        change({ browser_way: { is_allowed: allowed, addresses: allowed ? ["http://192.0.2.7:8482/proxy.pac"] : [] } });
        return null;
      },
      // Nimmt jede Datei sofort ganz an.
      send_bytes: async () => ({ status: 200, body: JSON.stringify({ state: "complete" }) }),
      attachment: async () => new Uint8Array(window.picture).buffer,
      file_content: async () => new Uint8Array(window.picture).buffer,
      save_file: async ({ name }) => name,
      add_file_part: async (part, { headers }) => Number(headers.offset) + part.length,
      plugin_image: async () => new Uint8Array(window.picture).buffer,
      save_plugin_version: async ({ name }) => name,
      discard_refused: async ({ changes }) => {
        window.entries = entries = entries.filter((text) => !changes.includes(JSON.parse(text).id));
        return null;
      },
      write: async ({ request }) => {
        window.onWrite?.(request.actions);
        return commands.load();
      },
      ask_temp_server: async () => {
        change({ state: "waiting" });
        return null;
      },
    };
    Object.assign(window, { change, calls, server, sizes, entries });
    window.__TAURI__ = {
      core: {
        invoke: (command, args, options) => {
          calls.push(command);
          return commands[command] ? commands[command](args, options) : Promise.reject(`${command} fehlt`);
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

  // Ältere Server geben dem PC keine Dateien, dann steht dazu auch nichts da.
  assert.equal(await page.getByText("Dateien").count(), 0);
  const files = { files: 11, size: 12_400_000_000, missing_files: 1, missing_size: 3_200_000_000, is_disk_full: true, reported_at: 1766400000000 };
  await page.evaluate((files) => {
    const { chosen } = window.server;
    window.server.file_sizes = { [chosen.projects[0]]: 15_600_000_000 };
    chosen.files = files;
  }, files);
  await button(page, "Liste aktualisieren").click();
  await page.getByText("11 von 12 Dateien sind dort bereit, 3,2 GB fehlen noch. Auf der Festplatte ist zu wenig Platz.").waitFor();
  await page.getByText("Der PC von Kim speichert alle Dateien der ausgewählten Projekte, zurzeit 15,6 GB.").waitFor();
  await page.getByRole("radio", { name: "PC von Alex" }).click();
  await page.getByText("Dateien, die Alex nicht sehen darf, sind dort verschlüsselt").waitFor();
  await page.getByRole("radio", { name: "PC von Kim (dieser PC)" }).click();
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
  await page.getByText("2 Geräte möchten auf diesen PC zugreifen.").waitFor();
  await page.getByRole("link", { name: "Temporärer Server (2)" }).waitFor();
  await page.getByRole("link", { name: "Ansehen" }).click();
  await heading(page, "Temporärer Server").waitFor();
  // Hier stehen die Anfragen schon, der Hinweis darauf ist weg.
  assert.equal(await page.getByText("2 Geräte möchten").count(), 0);
  await assertFitsPhone(page);

  await button(page, "Hereinlassen: Alex").click();
  await row(page, "Alex").getByText("Darf herein, auch beim nächsten Mal").waitFor();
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

scenario("Wer Internet hat, wird gefragt und kann das Weiterleiten beenden", async ({ anotherBrowser }) => {
  const page = await openApp(anotherBrowser, { bridge: "offered" });
  const menu = page.getByRole("link", { name: "Temporärer Server", exact: true });
  await page.getByText("Das verbraucht Datenvolumen.").waitFor();
  await page.getByText("Auch Dateien aus Projekten, Chat und GDTF-Ablage bis 10 MB gehen darüber.").waitFor();
  await assertFitsPhone(page);
  await page.evaluate(() => { window.fails = "Du bist nicht angemeldet."; });
  await button(page, "Erlauben").click();
  await page.getByText("Nicht geändert. Du bist nicht angemeldet.").waitFor();
  await page.evaluate(() => { window.fails = null; });
  await button(page, "Erlauben").click();
  await page.getByText("muss noch jemand dieses Gerät hereinlassen").waitFor();
  assert.equal(await page.getByText("Nicht geändert.").count(), 0);
  await change(page, { bridge: "active" });
  await page.getByText("Andere Geräte dürfen dein Internet mitbenutzen.").click();
  await assertFitsPhone(page);
  assert.equal(await status(page).textContent(), "Verbunden");
  assert.equal(await menu.count(), 0);
  await button(page, "Weiterleiten beenden").click();

  // Ein Nein lässt sich zurücknehmen, fragt aber nicht von selbst wieder.
  await page.getByText("Andere Geräte dürfen").waitFor({ state: "detached" });
  await menu.click();
  await page.getByRole("heading", { name: "Dein Internet mitbenutzen lassen" }).waitFor();
  await assertFitsPhone(page);
  await button(page, "Weiterleiten erlauben").click();
  await page.getByText("muss noch jemand dieses Gerät hereinlassen").waitFor();
}, { viewport: { width: 360, height: 740 } });

scenario("Über jeden Tempshare, der das eigene Internet nutzt, entscheidet die Person einzeln", async ({ anotherBrowser }) => {
  const film = { device: "d".repeat(32), id: "1".repeat(32), name: "Zoe", files: 1, size: 5_000_000_000, allowed: null };
  const plans = { ...film, id: "2".repeat(32), files: 3, size: 2_000_000 };
  const page = await openApp(anotherBrowser, { bridge: "active", carried: { shares: [film], bytes: 0 } });
  const asks = (text) => page.getByRole("alert").filter({ hasText: text });
  await asks("Zoe möchte 1 Datei mit zusammen 5,0 GB über dein Internet teilen.").waitFor();
  await asks("So viel Datenvolumen verbraucht jeder, der alles lädt.").waitFor();
  await assertFitsPhone(page);

  await page.evaluate(() => { window.fails = "Du bist nicht angemeldet."; });
  await button(page, "Teilen erlauben").click();
  await page.getByText("Nicht geändert. Du bist nicht angemeldet.").waitFor();
  await page.evaluate(() => { window.fails = null; });
  await button(page, "Teilen erlauben").click();
  await asks("5,0 GB").waitFor({ state: "detached" });

  // Die nächste Anfrage braucht eine eigene Antwort.
  await change(page, { carried: { shares: [{ ...film, allowed: true }, plans], bytes: 7_500_000_000 } });
  await asks("Zoe möchte 3 Dateien mit zusammen 2,0 MB").waitFor();
  await page.getByText("Andere Geräte dürfen dein Internet mitbenutzen.").click();
  await page.getByText("Für Dateien bisher übertragen: 7,5 GB").waitFor();
  await assertFitsPhone(page);
  await button(page, "Ablehnen").click();
  await asks("3 Dateien").waitFor({ state: "detached" });
  assert.equal(await button(page, "Teilen beenden").count(), 1);

  // Dieselbe Kennung mit mehr Daten ist eine neue Frage.
  await change(page, { carried: { shares: [{ ...film, size: 9_000_000_000 }], bytes: 7_500_000_000 } });
  await asks("9,0 GB").waitFor();
  await button(page, "Teilen erlauben").click();
  await page.getByText("1 Datei, 9,0 GB").waitFor();
  await button(page, "Teilen beenden").click();
  await page.getByText("Darüber werden gerade geteilt:").waitFor({ state: "detached" });
}, { viewport: { width: 360, height: 740 } });

scenario("Die Anzeige sagt, über wen man den Hauptserver erreicht", async ({ anotherBrowser }) => {
  const page = await openApp(anotherBrowser, { link: "offline", state: "connected", bridge: { through: "Alex" } });
  await page.locator(".storage b", { hasText: "Über ein anderes Gerät verbunden" }).waitFor();
  await page.getByText("Du erreichst den Hauptserver über das Gerät von Alex.").click();
  await page.getByText("wartet auf eigenes Internet").waitFor();
  await page.getByText("Dateien aus Projekten, Chat und GDTF-Ablage warten.").waitFor();
  await change(page, { file_limit: 10_000_000 });
  await page.getByText("Dateien aus Projekten, Chat und GDTF-Ablage gehen bis 10 MB darüber, größere warten.").waitFor();
  // Dass erst der Hauptserver bestätigt, stimmt hier nicht mehr.
  assert.equal(await page.getByText("Du arbeitest über den temporären Server").count(), 0);
  await assertFitsPhone(page);
  await change(page, { state: "hosting" });
  await page.getByText("Dieser PC ist der temporäre Server").waitFor();
  await page.getByText("Du erreichst den Hauptserver über das Gerät von Alex.").waitFor();
  await change(page, { state: "connected", bridge: "unused" });
  await page.getByText("Du arbeitest über den temporären Server").waitFor();
}, { viewport: { width: 360, height: 740 } });

scenario("Über ein anderes Gerät gehen kleine Dateien sofort, große warten auf eigenes Internet", async ({ open, anotherBrowser }) => {
  const entries = await storedProjects(open, ["Sommerfest"]);
  const permissions = ["read_projects", "edit_projects", "read_files", "write_files", "download_files"];
  const page = await openApp(anotherBrowser, { entries, permissions, link: "offline", state: "connected", bridge: { through: "Alex" } });
  await openProject(page, "Sommerfest");
  await page.getByRole("link", { name: "Dateien", exact: true }).click();
  await page.getByText("Du bist offline. Ansehen, Hoch- und Herunterladen").waitFor();

  await change(page, { file_limit: 10_000_000 });
  await page.getByText("Dateien bis 10 MB gehen darüber, größere warten").waitFor();
  await assertFitsPhone(page);
  const file = (name, size) => ({ name, mimeType: "application/octet-stream", buffer: Buffer.alloc(size, name) });
  // Die große steht zuerst und hält die kleine nicht auf.
  await page.locator('input[type=file][aria-label="Dateien hochladen"]').setInputFiles([file("Film.mov", 10_000_001), file("Plan.pdf", 10_000_000)]);
  await page.getByText("„Plan.pdf“ ist hochgeladen.").waitFor();
  const film = page.getByRole("list", { name: "Hochladen" }).getByRole("listitem");
  await film.getByText("Größer als 10 MB. Geht, sobald dieses Gerät selbst Internet hat.").waitFor();
  assert.deepEqual(await page.evaluate(() => window.sizes), [10_000_000]);
  await assertFitsPhone(page);

  await change(page, { link: "online", state: "unused", bridge: "unused", file_limit: null });
  await page.getByText("„Film.mov“ ist hochgeladen.").waitFor();
  assert.deepEqual(await page.evaluate(() => window.sizes), [10_000_000, 10_000_001]);
}, { viewport: { width: 360, height: 740 } });

scenario("Über ein anderes Gerät lädt ein Bild im Chat erst nach einem Klick", async ({ open, anotherBrowser }) => {
  const stored = await storedProjects(open, ["Sommerfest"]);
  const [first] = stored.map((text) => JSON.parse(text));
  const message = (number, name, size) => JSON.stringify({
    ...first,
    id: `${"0".repeat(30)}a${number}`,
    counter: first.counter + 100 + number,
    author: ALEX,
    project: CHAT,
    object: `${"0".repeat(30)}b${number}`,
    seen: [],
    confirmed: true,
    action: { set: { field: "message", value: { text: `project ${first.project} 1\nfile ${"ab".repeat(32)} ${size} ${name}\n` } } },
  });
  const entries = [...stored, message(1, "Bühne.png", 2_100_000), message(2, "Poster.png", 12_000_000), message(3, "Lied.mp3", 3_000_000), message(4, "Konzert.mp3", 30_000_000), message(5, "Ablauf.txt", 3_000)];
  const permissions = ["read_projects", "read_chat", "download_files"];
  const page = await openApp(anotherBrowser, { entries, permissions, link: "offline", state: "connected", bridge: { through: "Alex" }, file_limit: 10_000_000 });
  await page.evaluate((picture) => { window.picture = picture; }, [...photo.buffer]);
  // Ohne Adresse der App gäbe es keinen Player. Hier spielt niemand etwas ab.
  await page.evaluate(() => { window.EP_MEDIA = "http://127.0.0.1:1/media/"; });
  await openProject(page, "Sommerfest");
  await page.getByRole("navigation", { name: "Bereiche des Projekts" }).getByRole("link", { name: "Chat" }).click();
  const load = button(page, "Bild laden: Bühne.png");
  await load.waitFor();
  assert.equal(await load.textContent(), "Bild laden, 2,1 MB");
  await page.getByText("Dieses Bild ist nur mit Verbindung zum Server zu sehen.").waitFor();
  assert.equal(await button(page, "Bild laden: Poster.png").count(), 0);
  // Ton und Video holt sich der Player sonst schon beim Anzeigen.
  await button(page, "Abspielen: Lied.mp3").waitFor();
  await button(page, "Ansehen: Ablauf.txt").waitFor();
  assert.equal(await button(page, "Abspielen: Konzert.mp3").count(), 0);
  assert.equal(await page.locator("audio").count(), 0);
  assert.equal(await page.evaluate(() => window.calls.includes("attachment")), false);
  await assertFitsPhone(page);
  await load.click();
  await button(page, "Bild Bühne.png groß zeigen").waitFor();
  await button(page, "Abspielen: Lied.mp3").click();
  await page.getByLabel("Lied.mp3", { exact: true }).waitFor();
  assert.equal(await page.locator("audio").count(), 1);

  // Mit eigenem Internet laden Bilder wieder von selbst.
  await change(page, { link: "online", state: "unused", bridge: "unused", file_limit: null });
  await button(page, "Bild Poster.png groß zeigen").waitFor();
}, { viewport: { width: 360, height: 740 } });

scenario("Hat nur der festgelegte PC Internet, geht alles über ihn", async ({ anotherBrowser }) => {
  const page = await openApp(anotherBrowser, { bridge: { through_pc: "Kim" } });
  assert.equal(await status(page).textContent(), "Verbunden");
  await page.getByText("Du erreichst den Hauptserver über den PC von Kim.").click();
  await page.getByText("Dieses Gerät hat selbst kein Internet.").waitFor();
  await assertFitsPhone(page);

  // Dieselbe App am PC.
  await change(page, { bridge: { serving: 1 } });
  await page.getByText("1 Gerät erreicht den Hauptserver über diesen PC.").waitFor();
  await change(page, { bridge: { serving: 2 } });
  await page.getByText("2 Geräte erreichen den Hauptserver über diesen PC.").click();
  await page.getByText("Das verbraucht Datenvolumen, auch für Dateien.").waitFor();
  await assertFitsPhone(page);
  await button(page, "Beenden").click();
  await page.getByText("über diesen PC.").waitFor({ state: "detached" });
  await page.getByRole("link", { name: "Temporärer Server", exact: true }).click();
  await page.getByRole("heading", { name: "Geräte ohne Internet verbinden" }).waitFor();
  await assertFitsPhone(page);
  await button(page, "Wieder erlauben").click();
  await page.getByRole("heading", { name: "Geräte ohne Internet verbinden" }).waitFor({ state: "detached" });
}, { viewport: { width: 360, height: 740 } });

scenario("Am PC lässt sich der Weg für Browser ohne Internet einschalten", async ({ anotherBrowser }) => {
  const page = await openApp(anotherBrowser, { browser_way: { is_allowed: false, addresses: [] } });
  await page.getByRole("link", { name: "Temporärer Server", exact: true }).click();
  await page.getByRole("heading", { name: "iPad oder Handy ohne Internet" }).waitFor();
  await assertFitsPhone(page);
  await page.evaluate(() => { window.fails = "Kein Platz"; });
  await button(page, "Einschalten").click();
  await page.getByText("Nicht geändert. Kein Platz").waitFor();
  await page.evaluate(() => { window.fails = null; });
  await button(page, "Einschalten").click();
  await page.getByText("http://192.0.2.7:8482/proxy.pac").waitFor();
  await page.getByText("„Proxy konfigurieren“").waitFor();
  await assertFitsPhone(page);
  await change(page, { browser_way: { is_allowed: true, addresses: ["http://192.0.2.7:8482/proxy.pac", "http://198.51.100.9:8482/proxy.pac"] } });
  await page.getByText("in mehreren Netzen").waitFor();
  await change(page, { browser_way: { is_allowed: true, addresses: [] } });
  await page.getByText("Gerade gibt es keine Adresse.").waitFor();
  await button(page, "Ausschalten").click();
  await button(page, "Einschalten").waitFor();
  // Ohne eigenes Internet kann der PC niemanden weiterreichen.
  await change(page, { browser_way: null });
  await page.getByRole("heading", { name: "iPad oder Handy ohne Internet" }).waitFor({ state: "detached" });
}, { viewport: { width: 360, height: 740 } });

scenario("Am PC stehen Adresse und QR-Code, und Browser zeigen ihren Code", async ({ anotherBrowser }) => {
  const page = await openApp(anotherBrowser, { link: "offline", state: "hosting" });
  await page.getByRole("link", { name: "Temporärer Server", exact: true }).click();
  await page.getByText("Gerade gibt es keine Adresse.").waitFor();
  await change(page, { addresses: ["http://192.0.2.7:8480/"] });
  await page.getByRole("img", { name: "QR-Code mit dem Link" }).waitFor();
  await page.getByText("http://192.0.2.7:8480/").waitFor();
  assert.equal(await page.getByText("in mehreren Netzen").count(), 0);
  await change(page, { addresses: ["http://192.0.2.7:8480/", "http://198.51.100.9:8480/"] });
  await page.getByText("in mehreren Netzen").waitFor();

  await change(page, {
    devices: [{ id: ALEX, name: "Alex", state: "accepted" }],
    browsers: [{ id: ZOE, name: "Handy von Zoe", code: "0412", state: "requested" }],
  });
  await page.getByRole("link", { name: "Temporärer Server (1)" }).waitFor();
  await row(page, "Handy von Zoe").getByText("Browser mit dem Code 0412").waitFor();
  // Ein neues Fenster wäre schon ein neuer Browser. Sperren hülfe nicht.
  assert.equal(await button(page, "Sperren: Handy von Zoe").count(), 0);
  await assertFitsPhone(page);
  // Gemerkt wird, wenn die Person den Haken nicht wegnimmt.
  const remember = row(page, "Handy von Zoe").getByRole("checkbox", { name: "Beim nächsten Mal ohne Anfrage hereinlassen: Handy von Zoe" });
  assert.equal(await remember.isChecked(), true);
  await remember.click();
  await button(page, "Hereinlassen: Handy von Zoe").click();
  await row(page, "Handy von Zoe").getByText("Darf dieses Mal herein").waitFor();
  assert.equal(await remember.count(), 0);
  await button(page, "Rauswerfen: Handy von Zoe").click();
  await row(page, "Handy von Zoe").getByText("Abgelehnt").waitFor();
  await button(page, "Alle rauswerfen").click();
  await page.getByText("auch die von Browsern").waitFor();
  await page.getByRole("dialog").getByRole("button", { name: "Alle rauswerfen" }).click();
  await page.getByText("Noch hat kein Gerät angefragt.").waitFor();

  // Wer die Projekte selbst nicht lesen darf, gibt sie auch niemandem frei.
  await change(page, { permissions: ["edit_projects"], addresses: [], browsers: [] });
  await page.getByText("brauchst du in allen Projekten dieses PCs das Recht „Projekte lesen“").waitFor();
  assert.equal(await page.getByText("Gerade gibt es keine Adresse.").count(), 0);

  await change(page, { link: "online", state: "unused", addresses: [] });
  await page.getByRole("heading", { name: "Im Browser mitlesen" }).waitFor({ state: "detached" });
}, { viewport: { width: 360, height: 740 } });

const GALA = {
  id: "a".repeat(32), name: "Sommergala", location: "Halle 1", period: [20833, 20835], note: "Strom ab 8 Uhr",
  tasks: [{ title: "Truss bestellen", done: false }],
  packing: [{ title: "Lampe", quantity: 4, packed: true, returned: false }],
  fixtures: [{ name: "Spot (101)", circuit: "Bühne L1.2", address: "2.101" }],
};
const accepted = (...projects) => ({ accepted: { main_servers: ["https://planer.example.com"], projects } });

/**
 * Ein nachgestellter temporärer Server, wie `lan_website.rs` in ep-app. `set` ändert,
 * was ein Browser mit Cookie bekommt. `requests` sind alle Anfragen außer Dateien.
 */
async function servePc() {
  let version = 1;
  let state = "new";
  let waiting = [];
  const requests = [];
  const set = (new_) => {
    state = new_;
    version += 1;
    waiting.forEach((go) => go());
    waiting = [];
  };
  const server = createServer(async (request, response) => {
    const { pathname, searchParams } = new URL(request.url, "http://pc");
    if (pathname !== "/api/local") {
      const name = pathname === "/" ? "index.html" : pathname.slice(1);
      try {
        let content = await readFile(new URL(name, DIST));
        if (name === "index.html") content = String(content).replace("<head>", '<head><meta name="temporary-server" content="">');
        const type = { html: "text/html", js: "text/javascript", wasm: "application/wasm", css: "text/css" }[name.split(".").pop()];
        response.writeHead(200, { "content-type": type ?? "application/octet-stream", ...(await policyFor(name, { onlyOwn: true })) }).end(content);
      } catch {
        response.writeHead(404).end();
      }
      return;
    }
    requests.push(request.method);
    const headers = { "content-type": "application/json" };
    const answer = (state) => response.writeHead(200, headers).end(JSON.stringify({ version, state }));
    if (request.method === "POST") {
      let body = "";
      for await (const part of request) body += part;
      if (!JSON.parse(body).name.trim()) {
        response.writeHead(400, headers).end(JSON.stringify({ error: "Gib einen Namen mit höchstens 60 Zeichen ein" }));
        return;
      }
      headers["set-cookie"] = "temporary-server=1.2; Path=/; HttpOnly; SameSite=Strict";
      set({ waiting: { code: "0412" } });
      answer(state);
      return;
    }
    if (Number(searchParams.get("seen")) === version) await new Promise((go) => { waiting.push(go); setTimeout(go, 10_000).unref(); });
    answer(request.headers.cookie || state === "closed" ? state : "new");
  });
  const listen = (port) => new Promise((resolve) => server.listen(port, "127.0.0.1", resolve));
  await listen(0);
  const { port } = server.address();
  const stop = () => new Promise((resolve) => { server.close(resolve); server.closeAllConnections(); });
  return { url: `http://${OTHER_HOST}:${port}/`, set, requests, halt: stop, restart: () => listen(port), stop: () => server.listening && stop() };
}

scenario("Im Browser am temporären Server liest man nur nach der Entscheidung am PC", async ({ open, server }) => {
  const page = await open();
  await heading(page, "Am temporären Server mitlesen").waitFor();
  await page.getByText("Die Verbindung ist nicht verschlüsselt.").waitFor();
  assert.equal(await page.locator("input[type=password]").count(), 0);
  await button(page, "Anfragen").click();
  await page.getByText("Gib einen Namen mit höchstens 60 Zeichen ein.").waitFor();
  await page.getByLabel("Wer bist du?").fill("Handy von Alex");
  await assertFitsPhone(page);
  await button(page, "Anfragen").click();
  await heading(page, "Warte auf Einlass").waitFor();
  await page.getByText("0412").waitFor();
  assert.equal(await page.getByText("Sommergala").count(), 0);

  server.set(accepted(GALA));
  await heading(page, "Projekte am temporären Server").waitFor();
  for (const text of ["Truss bestellen", "4 Stück · Gepackt", "Stromkreis Bühne L1.2 · DMX 2.101", "Eine Elektrofachkraft muss den Plan prüfen."]) {
    await page.getByText(text).waitFor();
  }
  // Es gibt nichts zum Ändern.
  assert.equal(await page.locator("button, input, select, textarea").count(), 0);
  await assertFitsPhone(page);
  server.set(accepted({ ...GALA, tasks: [{ title: "Truss bestellen", done: true }] }));
  await page.getByText("Erledigt").waitFor();

  server.set("rejected");
  await heading(page, "Nicht eingelassen").waitFor();
  assert.equal(await page.getByText("Sommergala").count(), 0);
  await page.getByLabel("Wer bist du?").fill("Handy von Alex");
  await button(page, "Noch einmal anfragen").click();
  await heading(page, "Warte auf Einlass").waitFor();
  server.set(accepted(GALA));
  await heading(page, "Projekte am temporären Server").waitFor();
  server.set("new");
  await page.getByText("Am PC wurde dein Zugang beendet.").waitFor();

  // Der Browser behält nichts.
  const kept = await page.evaluate(async () => [
    localStorage.length, sessionStorage.length, (await indexedDB.databases()).length, document.cookie,
  ]);
  assert.deepEqual(kept, [0, 0, 0, ""]);
}, { serve: servePc, viewport: { width: 360, height: 740 } });

scenario("Der Browser sagt, wenn der PC weg oder der Hauptserver zurück ist", async ({ open, server }) => {
  const page = await open();
  await page.getByLabel("Wer bist du?").fill("Tablet");
  await button(page, "Anfragen").click();
  await heading(page, "Warte auf Einlass").waitFor();
  server.set(accepted(GALA, { ...GALA, id: "b".repeat(32), name: "Messe" }));
  await page.getByRole("heading", { name: "Sommergala" }).waitFor();
  // Bei mehreren Projekten sucht man sich eins aus.
  assert.equal(await page.getByText("Truss bestellen").first().isVisible(), false);
  await page.getByRole("heading", { name: "Messe" }).click();
  await page.getByText("Truss bestellen").last().waitFor();

  await server.halt();
  await heading(page, "Keine Verbindung zum PC").waitFor();
  assert.equal(await page.getByText("Sommergala").count(), 0);
  await server.restart();
  await page.getByRole("heading", { name: "Sommergala" }).waitFor();
  server.set("closed");
  await heading(page, "Der temporäre Server ist beendet").waitFor();
  const link = page.getByRole("link", { name: "Zum Hauptserver" });
  assert.equal(await link.getAttribute("href"), "https://planer.example.com");
  assert.equal(await page.getByText("Sommergala").count(), 0);
  // Mit zwei Hauptservern ist vielleicht nur Server 2 wieder da.
  server.set({ accepted: { main_servers: ["https://s1.example.com", "https://s2.example.com"], projects: [GALA] } });
  await page.getByRole("heading", { name: "Sommergala" }).waitFor();
  server.set("closed");
  assert.equal(await page.getByRole("link", { name: "Zu Server 1" }).getAttribute("href"), "https://s1.example.com");
  assert.equal(await page.getByRole("link", { name: "Zu Server 2" }).getAttribute("href"), "https://s2.example.com");
  await assertFitsPhone(page);
  // Danach antwortet der PC gar nicht mehr. Der Grund bleibt trotzdem stehen.
  await server.halt();
  await page.waitForTimeout(500);
  await heading(page, "Der temporäre Server ist beendet").waitFor();
}, { serve: servePc, viewport: { width: 360, height: 740 } });

scenario("Der Chat eines Projekts geht über den temporären Server, und die Texte sagen das", async ({ open, anotherBrowser }) => {
  const stored = await storedProjects(open, ["Sommerfest"]);
  const [first] = stored.map((text) => JSON.parse(text));
  const message = (number, author, text) => JSON.stringify({
    ...first,
    id: `${"0".repeat(30)}a${number}`,
    counter: first.counter + 100 + number,
    author,
    project: CHAT,
    object: `${"0".repeat(30)}b${number}`,
    seen: [],
    confirmed: false,
    action: { set: { field: "message", value: { text: `project ${first.project}\n${text}` } } },
  });
  const entries = [...stored, message(1, ALEX, "Wo ist die Leiter?"), message(2, KIM, "Hinter der Bühne.")];
  const permissions = ["read_projects", "read_chat", "write_chat"];
  const page = await openApp(anotherBrowser, { entries, permissions, link: "offline", state: "connected", chats: [first.project] });
  await page.getByText("Was heißt das?").click();
  await page.getByText("in ihrem Chat schreibst, sehen die anderen Geräte in diesem Netz sofort").waitFor();
  await page.getByText("auch Dateien und Sprachnachrichten im Chat").waitFor();
  await assertFitsPhone(page);
  await openProject(page, "Sommerfest");
  await page.getByRole("navigation", { name: "Bereiche des Projekts" }).getByRole("link", { name: /^Chat/ }).click();
  const said = (text) => page.getByRole("article").filter({ hasText: text });
  await said("Hinter der Bühne.").getByText("Geht an die Geräte am temporären Server.").waitFor();
  await said("Wo ist die Leiter?").getByText("Der Hauptserver hat diese Nachricht noch nicht bestätigt.").waitFor();
  await assertFitsPhone(page);

  // Ein PC mit einer älteren App gibt den Chat nicht weiter.
  await change(page, { chats: [] });
  await said("Hinter der Bühne.").getByText("Wird gesendet, sobald der Server erreichbar ist.").waitFor();
  await page.getByText("Andere Projekte, Dateien, Chat, Wiki").waitFor();

  // Mit einer neuen App am PC gehen auch Material und Wiki.
  await change(page, { chats: [first.project], has_material_and_wiki: true });
  await page.getByText("im Material und im Wiki änderst").waitFor();
  await page.getByText("Andere Projekte, Direktnachrichten, Dateien, GDTF-Ablage, Plugins").waitFor();
  await assertFitsPhone(page);

  // Direktnachrichten gehen nur an Personen, für die es einen Schlüssel gibt.
  await change(page, { direct_messages: [ALEX] });
  await page.getByText("so verschlüsselt, dass der PC sie nicht lesen kann").waitFor();
  await page.getByText("und Direktnachrichten mit Dateien.").waitFor();
  await assertFitsPhone(page);

  // Der PC speichert auch, was seine Person nicht lesen darf. Zeigen darf er es nicht.
  await change(page, { state: "hosting", chats: [first.project], permissions: ["read_projects", "write_chat"] });
  await said("Wo ist die Leiter?").waitFor({ state: "detached" });
  await said("Hinter der Bühne.").waitFor();
}, { viewport: { width: 360, height: 740 } });

scenario("Dateien kommen ohne Hauptserver vom PC, und die Texte sagen das", async ({ open, anotherBrowser }) => {
  const stored = await storedProjects(open, ["Sommerfest"]);
  const [first] = stored.map((text) => JSON.parse(text));
  const picture = [...photo.buffer];
  // Der Plan ist bestätigt, das neue Foto kennt nur dieser Rechner.
  const file = (number, name, confirmed) => [["file.name", name], ["file.content", `${`${number}`.repeat(64)} ${picture.length}`]]
    .map(([field, text], place) => JSON.stringify({
      ...first,
      id: `${"0".repeat(29)}c${number}${place}`,
      counter: first.counter + 100 + 10 * number + place,
      object: `${"0".repeat(30)}d${number}`,
      seen: [],
      confirmed,
      action: { set: { field, value: { text } } },
    }));
  const entries = [...stored, ...file(1, "Plan.png", true), ...file(2, "Neues Foto.png", false)];
  const permissions = ["read_projects", "read_files", "view_all_files", "download_files"];
  const page = await openApp(anotherBrowser, { entries, permissions, link: "offline", state: "connected" });
  await page.evaluate((picture) => { window.picture = picture; }, picture);
  await openProject(page, "Sommerfest");
  await page.getByRole("navigation", { name: "Bereiche des Projekts" }).getByRole("link", { name: /^Dateien/ }).click();
  await page.getByText("Du bist offline.").waitFor();
  const view = (name) => button(page, `Ansehen: ${name}`);
  assert.equal(await view("Plan.png").isDisabled(), true);

  await change(page, { files: [first.project] });
  await page.getByText("die Dateien kommen vom temporären Server").waitFor();
  assert.equal(await view("Neues Foto.png").isDisabled(), true);
  // Das kleine Bild lädt von selbst, denn der PC steht im selben Netz.
  const row = page.getByRole("listitem").filter({ hasText: "Plan.png" });
  await row.scrollIntoViewIfNeeded();
  await row.locator(".thumbnail img").waitFor({ state: "attached" });
  await view("Plan.png").click();
  await page.getByRole("dialog").getByRole("img", { name: "Plan.png" }).waitFor();
  await button(page.getByRole("dialog"), "Schließen").click();
  await button(page, "Herunterladen: Plan.png").click();
  await page.waitForFunction(() => window.calls.includes("save_file"));
  await page.getByText("Was heißt das?").click();
  await page.getByText("sie kommen von dem PC").waitFor();
  await page.getByText("Neue Dateien, andere Projekte, GDTF-Ablage").waitFor();
  await assertFitsPhone(page);

  // Mit einer neuen App am PC geht auch Neues über ihn, aber nicht über den Hauptserver.
  await change(page, { new_files: [first.project], permissions: [...permissions, "write_files"] });
  await page.getByText("Hinzufügen, Ansehen und Herunterladen gehen trotzdem").waitFor();
  assert.equal(await page.getByText("Sie warten auf diesem Gerät").count(), 0);
  await view("Neues Foto.png").click();
  await page.getByRole("dialog").getByRole("img", { name: "Neues Foto.png" }).waitFor();
  await button(page.getByRole("dialog"), "Schließen").click();
  await page.locator('input[type=file][aria-label="Dateien hochladen"]')
    .setInputFiles({ name: "Skizze.txt", mimeType: "text/plain", buffer: Buffer.from("Plan") });
  await page.getByText("„Skizze.txt“ ist hinzugefügt.").waitFor();
  const calls = await page.evaluate(() => window.calls);
  assert.ok(calls.indexOf("add_file_part") < calls.lastIndexOf("write"));
  assert.ok(!calls.includes("send_bytes"));
  await page.getByText("Eine neue Datei sehen die anderen, sobald er sie ganz hat.").waitFor();
  await page.getByText("Andere Projekte, GDTF-Ablage, Plugins und Entscheidungen").waitFor();
  await assertFitsPhone(page);

  // Wer nicht lesen darf, bringt auch nichts zum PC.
  await change(page, { permissions: ["read_projects", "write_files"] });
  await page.getByText("Sie warten auf diesem Gerät").waitFor();

  await change(page, { files: [], new_files: [], permissions });
  await page.getByText("Du bist offline.").waitFor();
  assert.equal(await view("Plan.png").isDisabled(), true);
}, { viewport: { width: 360, height: 740 } });

scenario("Dateien im Chat gehen über den temporären Server und bleiben hier, bis der Hauptserver sie hat", async ({ open, anotherBrowser }) => {
  const stored = await storedProjects(open, ["Sommerfest"]);
  const [first] = stored.map((text) => JSON.parse(text));
  const picture = [...photo.buffer];
  const message = (number, name, confirmed) => JSON.stringify({
    ...first,
    id: `${"0".repeat(30)}a${number}`,
    counter: first.counter + 100 + number,
    author: ALEX,
    project: CHAT,
    object: `${"0".repeat(30)}b${number}`,
    seen: [],
    confirmed,
    action: { set: { field: "message", value: { text: `project ${first.project} 1\nfile ${"ab".repeat(32)} ${picture.length} ${name}\n` } } },
  });
  const entries = [...stored, message(1, "Früher.png", true), message(2, "Bühne.png", false)];
  const permissions = ["read_projects", "read_chat", "write_chat", "download_files"];
  const page = await openApp(anotherBrowser, { entries, permissions, link: "offline", state: "connected", chats: [first.project] });
  await page.evaluate(({ picture, first, KIM, CHAT }) => {
    window.picture = picture;
    // Die App legt die Nachricht im Verlauf ab.
    window.onWrite = (actions) => {
      for (const { project, object, action } of actions) {
        window.entries.push(JSON.stringify({ ...first, id: `${"0".repeat(29)}e0${window.entries.length}`, counter: first.counter + 200 + window.entries.length, author: KIM, project, object, seen: [], confirmed: false, action }));
      }
    };
  }, { picture, first, KIM, CHAT });
  await openProject(page, "Sommerfest");
  await page.getByRole("navigation", { name: "Bereiche des Projekts" }).getByRole("link", { name: /^Chat/ }).click();
  const said = (text) => page.getByRole("article").filter({ hasText: text });
  const attach = async (name, text) => {
    await page.locator("input[type=file]:not([accept])").setInputFiles({ name, mimeType: "text/plain", buffer: Buffer.from("Plan") });
    await page.getByRole("textbox", { name: "Nachricht" }).fill(text);
    await button(page, "Senden").click();
  };

  // Ein PC mit einer älteren App nimmt keine Dateien.
  await attach("Ablauf.txt", "Der Ablauf");
  await said("Der Ablauf").getByText("Wird gesendet, sobald der Server erreichbar ist.").waitFor();
  assert.equal(await page.getByRole("img").count(), 0);

  // Beim Wechsel in den Verlauf steht die Nachricht auch keinen Augenblick doppelt da.
  await page.evaluate(() => {
    window.most = 0;
    new MutationObserver(() => {
      const shown = [...document.querySelectorAll("article")].filter((e) => e.textContent.includes("Der Ablauf"));
      window.most = Math.max(window.most, shown.length);
    }).observe(document.body, { childList: true, subtree: true });
  });
  await change(page, { chat_files: [first.project] });
  await said("Der Ablauf").getByText("Geht an die Geräte am temporären Server.").waitFor();
  assert.equal(await said("Der Ablauf").count(), 1);
  assert.equal(await page.evaluate(() => window.most), 1);
  await button(page, "Ansehen: Ablauf.txt").waitFor();
  await button(page, "Herunterladen: Ablauf.txt").waitFor();
  // Älteres hat der PC nicht.
  await button(page, "Bild Bühne.png groß zeigen").waitFor();
  await page.getByText("Dieses Bild ist nur mit Verbindung zum Server zu sehen.").waitFor();
  const calls = await page.evaluate(() => window.calls);
  assert.ok(calls.indexOf("add_file_part") < calls.lastIndexOf("write"));
  assert.ok(!calls.includes("send_bytes"));
  await page.getByText("Was heißt das?").click();
  await page.getByText("ebenso neue Dateien und Sprachnachrichten in ihrem Chat").waitFor();
  await page.getByText("Ältere Dateien im Chat gibt es erst wieder vom Hauptserver.").waitFor();
  await assertFitsPhone(page);

  await change(page, { is_pc_full: true });
  await page.getByText("ist kein Platz mehr").waitFor();
  await assertFitsPhone(page);
  await change(page, { is_pc_full: false });
  await page.getByText("ist kein Platz mehr").waitFor({ state: "detached" });

  // Lehnt der Hauptserver sie ab, ist die Datei noch da und geht noch einmal weg.
  const answer = (name, new_, data) => page.evaluate(({ name, new_, data }) => {
    const index = window.entries.findIndex((text) => text.includes(name));
    window.entries[index] = JSON.stringify({ ...JSON.parse(window.entries[index]), ...new_ });
    window.change({ data });
  }, { name, new_, data });
  await answer("Ablauf.txt", { refused: "content_missing" }, 1);
  await said("Der Ablauf").getByText("Nicht gesendet.").waitFor();
  await page.getByText("Der Server hat eine Nachricht mit Dateien abgelehnt.").waitFor();
  assert.equal(await page.getByText("Der Server hat Änderungen abgelehnt").count(), 0);
  await button(page, "Noch einmal versuchen").click();
  await said("Der Ablauf").getByText("Geht an die Geräte am temporären Server.").waitFor();

  // Erst nach der Bestätigung räumt die Seite auf.
  const kept = () => page.evaluate((KIM) => new Promise((resolve, reject) => {
    const request = indexedDB.open(`event-planner-outgoing-${KIM}`);
    request.onerror = reject;
    request.onsuccess = () => {
      const count = request.result.transaction("messages").objectStore("messages").count();
      count.onsuccess = () => { request.result.close(); resolve(count.result); };
    };
  }), KIM);
  assert.equal(await kept(), 1);
  await answer("Ablauf.txt", { confirmed: true }, 2);
  await said("Der Ablauf").getByText("Geht an die Geräte").waitFor({ state: "detached" });
  while (await kept()) await page.waitForTimeout(50);
  assert.equal(await said("Der Ablauf").count(), 1);
}, { viewport: { width: 360, height: 740 } });

scenario("Dateien in Direktnachrichten gehen über den temporären Server, wenn beide Seiten das können", async ({ open, anotherBrowser }) => {
  const stored = await storedProjects(open, ["Sommerfest"]);
  const [first] = stored.map((text) => JSON.parse(text));
  const picture = [...photo.buffer];
  const received = JSON.stringify({
    ...first,
    id: `${"0".repeat(30)}a1`,
    counter: first.counter + 100,
    author: ALEX,
    project: CHAT,
    object: `${"0".repeat(30)}b1`,
    seen: [],
    confirmed: false,
    action: { set: { field: "message", value: { text: `person ${KIM} 1\nfile ${"ab".repeat(32)} ${picture.length} Bühne.png\n` } } },
  });
  const permissions = ["read_projects", "read_direct", "write_direct"];
  const page = await openApp(anotherBrowser, {
    entries: [...stored, received], permissions, link: "offline", state: "connected",
    chats: [first.project], chat_files: [first.project], direct_messages: [ALEX, KIM],
  });
  await page.evaluate(({ picture, first, KIM }) => {
    window.picture = picture;
    window.onWrite = (actions) => {
      for (const { project, object, action } of actions) {
        window.entries.push(JSON.stringify({ ...first, id: `${"0".repeat(29)}e0${window.entries.length}`, counter: first.counter + 200 + window.entries.length, author: KIM, project, object, seen: [], confirmed: false, action }));
      }
    };
  }, { picture, first, KIM });
  await page.evaluate((id) => { location.hash = `#/chat/${id}`; }, ALEX);
  const said = page.getByRole("article").filter({ hasText: "Der Ablauf" });
  await page.locator("input[type=file]:not([accept])").setInputFiles({ name: "Ablauf.txt", mimeType: "text/plain", buffer: Buffer.from("Plan") });
  await page.getByRole("textbox", { name: "Nachricht" }).fill("Der Ablauf");
  await button(page, "Senden").click();

  // Ein PC mit einer älteren App nimmt in Direktnachrichten keine Dateien.
  await said.getByText("Wird gesendet, sobald der Server erreichbar ist.").waitFor();
  await page.getByText("Was heißt das?").click();
  await page.getByText("auch Direktnachrichten mit Dateien.").waitFor();

  await change(page, { direct_files: [ALEX, KIM] });
  await said.getByText("Geht an die Geräte am temporären Server.").waitFor();
  assert.equal(await said.count(), 1);
  const calls = await page.evaluate(() => window.calls);
  assert.ok(calls.indexOf("add_file_part") < calls.lastIndexOf("write"));
  assert.ok(!calls.includes("send_bytes"));
  await page.getByText("auch mit Dateien und Sprachnachrichten").waitFor();
  assert.equal(await page.getByText("auch Direktnachrichten mit Dateien.").count(), 0);

  // Der PC gibt sie nur denen, die auch herunterladen dürfen.
  await page.getByText("Dieses Bild ist nur mit Verbindung zum Server zu sehen.").waitFor();
  await assertFitsPhone(page);
  await change(page, { permissions: [...permissions, "download_files"] });
  await button(page, "Bild Bühne.png groß zeigen").waitFor();
  await assertFitsPhone(page);
}, { viewport: { width: 360, height: 740 } });

scenario("Neues in GDTF-Ablage und Plugins geht über den temporären Server, Älteres nicht", async ({ open, anotherBrowser }) => {
  const stored = await storedProjects(open, ["Sommerfest"]);
  const first = JSON.parse(stored[0]);
  const picture = [...photo.buffer];
  const permissions = ["read_projects", "read_gdtf", "write_gdtf", "read_plugins", "write_plugins", "download_files"];
  const page = await openApp(anotherBrowser, {
    entries: stored, permissions, link: "offline", state: "connected",
    chats: [first.project], files: [first.project], new_files: [first.project], chat_files: [first.project],
    has_material_and_wiki: true, direct_messages: [ALEX, KIM], direct_files: [ALEX, KIM],
  });
  await page.evaluate(({ picture, first, KIM }) => {
    window.picture = picture;
    window.onWrite = (actions) => {
      for (const { project, object, action } of actions) {
        window.entries.push(JSON.stringify({ ...first, id: `${"0".repeat(29)}e0${window.entries.length}`, counter: first.counter + 200 + window.entries.length, author: KIM, project, object, seen: [], confirmed: false, action }));
      }
    };
  }, { picture, first, KIM });
  const confirmAll = (data) => page.evaluate((data) => {
    window.entries.forEach((text, index) => { window.entries[index] = JSON.stringify({ ...JSON.parse(text), confirmed: true }); });
    window.change({ data });
  }, data);
  const pick = (name, ...files) => page.locator(`input[type=file][aria-label="${name}"]`).setInputFiles(files);
  const file = (name, buffer) => ({ name, mimeType: "application/octet-stream", buffer });

  // Ein PC mit einer älteren App gibt beides nicht weiter.
  await nav(page, "GDTF");
  await page.getByText("Du bist offline.").waitFor();
  assert.equal(await button(page, "Dateien hochladen").isDisabled(), true);
  await page.getByText("Was heißt das?").click();
  await page.getByText("Andere Projekte, GDTF-Ablage, Plugins und Entscheidungen").waitFor();

  await change(page, { has_libraries: true });
  await page.getByText("Neue Dateien gehen trotzdem über den temporären Server.").waitFor();
  await page.getByText("in der GDTF-Ablage und bei den Plugins änderst").waitFor();
  await page.getByText("Ältere Dateien im Chat, in der GDTF-Ablage und bei den Plugins").waitFor();
  assert.equal(await page.getByText("auch Direktnachrichten mit Dateien.").count(), 0);
  await assertFitsPhone(page);
  await page.getByText("Was heißt das?").click();
  await pick("Dateien hochladen", file("spot.gdtf", gdtfFile()), file("kaputt.gdtf", Buffer.from("kein Archiv")));
  await page.getByText("„spot.gdtf“ ist hinzugefügt.").waitFor();
  // Eine ungültige kommt gar nicht erst zum PC.
  await page.getByText("Nicht hinzugefügt.").waitFor();
  assert.equal(await page.evaluate(() => window.calls.filter((call) => call === "add_file_part").length), 1);
  const save = button(page, "Herunterladen: Beispiel Spot 1, Erste Fassung");
  await save.click();
  await page.waitForFunction(() => window.calls.includes("save_file"));
  await assertFitsPhone(page);

  await nav(page, "Plugins");
  await button(page, "Neues Plugin").click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Titel").fill("Farbkreis");
  await dialog.getByLabel("Pult").fill("grandMA3");
  await pick("Bilder hinzufügen", { ...photo, name: "Menü.png" });
  await button(dialog, "Bild 1 entfernen").waitFor();
  await button(dialog, "Anlegen").click();
  await heading(page, "Farbkreis").waitFor();
  await page.getByText("Neue Versionen und Bilder gehen trotzdem über den temporären Server.").waitFor();
  await page.locator(".plugin-image img").waitFor();
  await button(page, "Version hochladen").click();
  await dialog.getByLabel("Versionsnummer").fill("1.0");
  await dialog.getByLabel("Passende Software des Pults").fill("2.1");
  await pick("Dateien auswählen", file("Farbkreis.xml", Buffer.from("<GMA3/>")), file("Farbkreis.lua", Buffer.from("return 1")));
  await button(dialog, "2 Dateien hochladen").click();
  await page.getByText("Version 1.0 ist hinzugefügt.").waitFor();
  await button(page, "Herunterladen: Version 1.0").click();
  await page.waitForFunction(() => window.calls.includes("save_plugin_version"));
  assert.ok(!(await page.evaluate(() => window.calls)).includes("send_bytes"));
  await assertFitsPhone(page);

  // Was der Hauptserver schon hat, gibt der PC nicht weiter.
  await confirmAll(1);
  await page.waitForFunction(() => document.querySelector('[aria-label="Herunterladen: Version 1.0"]').disabled);
  await nav(page, "GDTF");
  await save.waitFor();
  assert.equal(await save.isDisabled(), true);

  // Ohne das Recht zu schreiben fehlt die Auswahl.
  await change(page, { permissions: permissions.filter((one) => !one.startsWith("write")) });
  await button(page, "Dateien hochladen").waitFor({ state: "detached" });
  await assertFitsPhone(page);
}, { viewport: { width: 360, height: 740 } });
