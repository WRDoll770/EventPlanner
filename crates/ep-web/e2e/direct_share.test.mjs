// Klicktests für den Code „Hier im Netz“ der Desktop-App, direkt oder über den temporären
// Server. Die App ist hier nur nachgestellt.
import assert from "node:assert/strict";

import { assertFitsPhone, nav, scenario } from "./browser.mjs";

const KIM = "a".repeat(32);
const LINK = "3deda66706db505be359a17cf3315c45";
const WLAN = { server: "http://192.168.1.7:8481", network: "WLAN" };
const CABLE = { server: "http://10.0.0.2:8481", network: "Ethernet" };

/** Öffnet die Seite so, wie die Desktop-App es tut, mit einer geteilten Datei. */
async function openApp(anotherBrowser, server, link = "online") {
  const app = await anotherBrowser();
  await app.context.addInitScript(({ KIM, LINK, server, link }) => {
    const share = {
      link: LINK, files: [{ name: "Film.mov", size: 5_000_000_000, modified_at: 1 }], has_password: false,
      status: { shared: { until: Date.now() + 3_600_000 } }, unreadable: [], downloads: [],
    };
    const now = {
      version: 1, shares: { list: [share] }, is_connected: true, is_broken: false, problem: null,
      local_address: null, direct: null, temp_server: null, asks_to_close: false,
    };
    let waiting = [];
    window.change = (changes) => {
      Object.assign(now, changes, { version: now.version + 1 });
      waiting.forEach((go) => go());
      waiting = [];
    };
    const temp_server = { state: "unused", devices: [], website: { addresses: [], browsers: [] }, bridge: "unused" };
    const signed_in = { server, servers: [], is_provisional: false, on_second: [], id: KIM, name: "Kim", is_admin: false, permissions: ["share_temporarily"], projects: {}, link, problem: null, temp_server };
    const nothing = { entries: [], decisions: [], device: KIM, author: KIM, may_resolve: false, resolves_in: {}, names: {}, absent: {}, hidden_bookings: "[]", done: true };
    const commands = {
      overview: ({ seen }) => (seen === 1 ? new Promise(() => {}) : { version: 1, data: 0, place: { signed_in } }),
      load: () => nothing,
      load_local: () => nothing,
      shares: async ({ seen }) => {
        if (seen === now.version) await new Promise((go) => waiting.push(go));
        return structuredClone(now);
      },
      request: () => ({ status: 500, body: null }),
      offer_online: ({ link }) => {
        if (window.fails) throw window.fails;
        const list = now.shares.list.map((one) => (one.link === link ? { ...one, online: "asked" } : one));
        window.change({ shares: { list } });
        return null;
      },
    };
    const invoke = async (command, args) => {
      if (!commands[command]) throw `${command} fehlt`;
      return commands[command](args);
    };
    window.__TAURI__ = { core: { invoke } };
  }, { KIM, LINK, server, link });
  const page = await app.open();
  await nav(page, "Kurz teilen");
  await page.getByRole("heading", { level: 2, name: "Film.mov" }).waitFor();
  return page;
}

const change = (page, changes) => page.evaluate((changes) => window.change(changes), changes);
const direct = (addresses, was_reached = false) => ({ direct: { addresses, was_reached } });
const choice = (page) => page.getByLabel("In welchem Netz sind die anderen?");
const firewall = (page) => page.getByText("Die Seite öffnet sich auf dem anderen Gerät nicht?");
const shows = (page, server) => page.getByText(`${server}/s/${LINK}`, { exact: true }).waitFor();

scenario("Ohne Server im Netz zeigt die Desktop-App ihren eigenen Code", async ({ anotherBrowser }) => {
  const page = await openApp(anotherBrowser, "https://planer.example.com");
  await page.getByText("Der Code wird gerade vorbereitet").waitFor();
  await change(page, direct([]));
  await page.getByText("Dieser Rechner ist gerade in keinem Netz.").waitFor();
  assert.equal(await firewall(page).count(), 0);

  await change(page, direct([WLAN]));
  await shows(page, WLAN.server);
  // Der Weg über das Internet bleibt daneben stehen.
  await shows(page, "https://planer.example.com");
  await page.getByText("Diese Übertragung ist nicht verschlüsselt.").waitFor();
  assert.equal(await choice(page).count(), 0);

  await change(page, direct([WLAN, CABLE]));
  await choice(page).selectOption({ label: "Ethernet (10.0.0.2)" });
  await shows(page, CABLE.server);
  await assertFitsPhone(page);
  // Die Wahl bleibt, auch wenn sich die Reihenfolge ändert.
  await change(page, direct([WLAN, { server: "http://10.9.9.9:8481", network: "VPN" }, CABLE]));
  await page.getByRole("option", { name: "VPN (10.9.9.9)" }).waitFor({ state: "attached" });
  assert.equal(await choice(page).inputValue(), CABLE.server);
  await shows(page, CABLE.server);
  // Ist dieses Netz weg, gilt wieder die beste Adresse.
  await change(page, direct([WLAN]));
  await shows(page, WLAN.server);

  await firewall(page).click();
  await page.getByText("Vielleicht blockiert es die Firewall.").waitFor();
  await assertFitsPhone(page);
  await change(page, direct([WLAN], true));
  await firewall(page).waitFor({ state: "detached" });
  await shows(page, WLAN.server);

  await change(page, { is_connected: false, is_broken: true });
  await page.getByText("Der Code „Hier im Netz“ geht solange weiter.").waitFor();
}, { viewport: { width: 360, height: 740 } });

scenario("Mit einem Server im Netz bleibt es bei dessen Code", async ({ anotherBrowser }) => {
  const page = await openApp(anotherBrowser, "https://planer.example.com");
  await change(page, { local_address: "https://lan.example.com" });
  await shows(page, "https://lan.example.com");
  assert.equal(await firewall(page).count(), 0);
  assert.equal(await page.getByText("Dieser Rechner schickt die Dateien direkt").count(), 0);
});

const PC = "http://192.168.1.20:8481";
const INTERNET = "https://planer.example.com";
const until = () => ({ shared: { until: Date.now() + 3_600_000 } });

/** Der geteilte Film, wie ihn beide Server sehen. */
const film = (status, temp_server) => ({
  shares: {
    list: [{
      link: LINK, files: [{ name: "Film.mov", size: 5_000_000_000, modified_at: 1 }], has_password: false,
      status, temp_server, unreadable: [], downloads: [],
    }],
  },
});
const waiting = { offering: { duration: { secs: 3600, nanos: 0 } } };
const connected = (address) => ({ temp_server: { connected: { address } } });
const internetIsGone = (page) => page.getByText("weil der Hauptserver nicht erreichbar ist.").waitFor();
const hides = async (page, server) => assert.equal(await page.getByText(`${server}/s/${LINK}`).count(), 0);

scenario("Ohne Hauptserver geht Teilen über den temporären Server", async ({ anotherBrowser }) => {
  const page = await openApp(anotherBrowser, INTERNET, "offline");
  const offline = { is_connected: false, is_broken: true };
  await change(page, { ...offline, ...connected(null), ...film(waiting, until()) });
  await page.getByText("Der Code wird gerade vorbereitet").waitFor();
  await internetIsGone(page);
  await hides(page, INTERNET);
  await page.getByText("Teilen geht solange über den temporären Server").waitFor();

  await change(page, connected(PC));
  await shows(page, PC);
  await page.getByText("Diese Übertragung ist nicht verschlüsselt.").waitFor();
  assert.equal(await page.getByRole("button", { name: "Um 1 Stunde verlängern: Film.mov" }).isEnabled(), true);
  await assertFitsPhone(page);

  // Neues teilen geht auch.
  const again = page.getByRole("button", { name: "Weitere Dateien teilen" });
  await again.click();
  assert.equal(await page.getByRole("button", { name: "Teilen", exact: true }).isEnabled(), true);

  // Nach einem Wechsel der Adresse steht der neue Code da.
  const moved = "http://10.0.0.9:8481";
  await change(page, connected(moved));
  await shows(page, moved);
  await hides(page, PC);

  // Ohne beide Server steht statt der Codes der Grund da.
  await change(page, { temp_server: null });
  await page.getByText("weder der Hauptserver noch ein temporärer Server").waitFor();
  await hides(page, moved);
  await page.getByText("Du bist offline.").waitFor();
  assert.equal(await page.getByRole("button", { name: "Teilen", exact: true }).isEnabled(), false);
}, { viewport: { width: 360, height: 740 } });

scenario("Mit Internet stehen beide Codes da, und jeder gilt für sich", async ({ anotherBrowser }) => {
  const page = await openApp(anotherBrowser, INTERNET);
  await change(page, { ...connected(PC), ...film(until(), until()) });
  await shows(page, PC);
  await shows(page, INTERNET);
  await assertFitsPhone(page);

  await change(page, { is_connected: false, is_broken: true });
  await internetIsGone(page);
  await shows(page, PC);

  // Der temporäre Server hat alle rausgeworfen. Das Internet geht weiter.
  const ended = { over: "ended_by_temp_server" };
  await change(page, {
    is_connected: true, is_broken: false, local_address: "https://lan.example.com",
    ...film(until(), ended),
  });
  await shows(page, "https://lan.example.com");
  await shows(page, INTERNET);
  await hides(page, PC);
  await change(page, { is_connected: false, is_broken: true });
  await page.getByText("Am temporären Server wurde das Teilen beendet.").waitFor();
});

scenario("Ist dieser Rechner der temporäre Server, zeigt er seinen eigenen Code", async ({ anotherBrowser }) => {
  // Der Hauptserver steht im selben Netz und ist ausgefallen.
  const page = await openApp(anotherBrowser, "https://planer.local", "offline");
  await change(page, {
    is_connected: false, is_broken: true, temp_server: "here", ...film(waiting, until()), ...direct([WLAN, CABLE]),
  });
  await shows(page, WLAN.server);
  await choice(page).selectOption({ label: "Ethernet (10.0.0.2)" });
  await shows(page, CABLE.server);
  await hides(page, "https://planer.local");
});

scenario("Ohne eigenes Internet geht es über ein anderes Gerät, wenn dort jemand zustimmt", async ({ anotherBrowser }) => {
  const page = await openApp(anotherBrowser, INTERNET, "offline");
  const answered = (online, status = waiting) => {
    const { shares: { list: [share] } } = film(status, until());
    return { shares: { list: [{ ...share, online }] } };
  };
  await change(page, { is_connected: false, is_broken: true, ...connected(PC), ...film(waiting, until()), online_through: "Alex" });
  await page.getByText("Alex muss vorher zustimmen.").waitFor();
  await hides(page, INTERNET);
  await shows(page, PC);
  await assertFitsPhone(page);

  const offer = page.getByRole("button", { name: "Online anbieten" });
  await page.evaluate(() => { window.fails = "Die Verbindung ist weg."; });
  await offer.click();
  await page.getByText("Nicht gefragt. Die Verbindung ist weg.").waitFor();
  await page.evaluate(() => { window.fails = null; });
  await offer.click();
  await page.getByText("Am Gerät von Alex muss noch jemand zustimmen.").waitFor();

  await change(page, answered("declined"));
  await page.getByText("Am Gerät von Alex hat jemand abgelehnt.").waitFor();
  await assertFitsPhone(page);
  await page.getByRole("button", { name: "Noch einmal fragen" }).click();
  await page.getByText("Am Gerät von Alex muss noch jemand zustimmen.").waitFor();

  await change(page, { is_connected: true, is_broken: false, is_detour: true, ...answered("allowed", until()) });
  await shows(page, INTERNET);
  await page.getByText("Die Dateien laufen über das Gerät von Alex.").waitFor();
  await shows(page, PC);
  await assertFitsPhone(page);

  // Was dort niemand erlaubt hat, kennt der Hauptserver nicht.
  await change(page, film(waiting, until()));
  await offer.waitFor();
  await hides(page, INTERNET);

  // Mit eigenem Internet braucht es niemanden mehr.
  await change(page, { is_detour: false, online_through: null, ...film(until(), until()) });
  await shows(page, INTERNET);
  assert.equal(await page.getByText("über das Gerät von Alex").count(), 0);
}, { viewport: { width: 360, height: 740 } });
