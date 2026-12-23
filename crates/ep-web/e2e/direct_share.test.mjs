// Klicktests für den direkten Code der Desktop-App. Sie ist hier nur nachgestellt.
import assert from "node:assert/strict";

import { assertFitsPhone, nav, scenario } from "./browser.mjs";

const KIM = "a".repeat(32);
const LINK = "3deda66706db505be359a17cf3315c45";
const WLAN = { server: "http://192.168.1.7:8481", network: "WLAN" };
const CABLE = { server: "http://10.0.0.2:8481", network: "Ethernet" };

/** Öffnet die Seite so, wie die Desktop-App es tut, mit einer geteilten Datei. */
async function openApp(anotherBrowser, server) {
  const app = await anotherBrowser();
  await app.context.addInitScript(({ KIM, LINK, server }) => {
    const share = {
      link: LINK, files: [{ name: "Film.mov", size: 5_000_000_000, modified_at: 1 }], has_password: false,
      status: { shared: { until: Date.now() + 3_600_000 } }, unreadable: [], downloads: [],
    };
    const now = {
      version: 1, shares: { list: [share] }, is_connected: true, is_broken: false, problem: null,
      local_address: null, direct: null, asks_to_close: false,
    };
    let waiting = [];
    window.change = (changes) => {
      Object.assign(now, changes, { version: now.version + 1 });
      waiting.forEach((go) => go());
      waiting = [];
    };
    const temp_server = { state: "unused", devices: [], website: { addresses: [], browsers: [] } };
    const signed_in = { server, servers: [], is_provisional: false, on_second: [], id: KIM, name: "Kim", is_admin: false, permissions: ["share_temporarily"], link: "online", problem: null, temp_server };
    const nothing = { entries: [], decisions: [], device: KIM, author: KIM, may_resolve: false, names: {}, absent: {}, done: true };
    const commands = {
      overview: ({ seen }) => (seen === 1 ? new Promise(() => {}) : { version: 1, data: 0, place: { signed_in } }),
      load: () => nothing,
      load_local: () => nothing,
      shares: async ({ seen }) => {
        if (seen === now.version) await new Promise((go) => waiting.push(go));
        return structuredClone(now);
      },
      request: () => ({ status: 500, body: null }),
    };
    const invoke = async (command, args) => {
      if (!commands[command]) throw `${command} fehlt`;
      return commands[command](args);
    };
    window.__TAURI__ = { core: { invoke } };
  }, { KIM, LINK, server });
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
