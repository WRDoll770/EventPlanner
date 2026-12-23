// Klicktests für den Link zum Abonnieren des Kalenders mit dem echten Server.
import assert from "node:assert/strict";

import { assertFitsPhone, button, createProject, heading, scenario, serveApp, setUp } from "./browser.mjs";

const openAccount = async (page) => {
  await page.getByRole("link", { name: "Mein Konto: Kim" }).click();
  await heading(page, "Mein Konto").waitFor();
};
const card = (page) => page.getByRole("region", { name: "Dein Link zum Abonnieren" });
const shownLink = (page) => card(page).locator("code").innerText();
const confirm = (page, name) => page.getByRole("dialog").getByRole("button", { name }).click();

/** Ruft den Link ab wie eine Kalender-App hinter einem HTTPS-Proxy, ohne Anmeldung. */
async function subscribe(link) {
  const response = await fetch(link, { headers: { "x-forwarded-proto": "https" } });
  const text = await response.text();
  return { status: response.status, names: [...text.matchAll(/^SUMMARY:(.*)\r$/gm)].map((match) => match[1]) };
}

const serveWithDebugLog = () => serveApp({ settings: { EP_LOG: "debug" } });

scenario("Link anlegen, abonnieren, erneuern und abschalten", async ({ open, context, server }) => {
  const page = await open();
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await setUp(page, server);
  await page.getByRole("link", { name: "Projekte", exact: true }).click();
  await createProject(page, { name: "Winterklang" });
  await openAccount(page);
  await page.getByText("Gib den Link nicht weiter.").waitFor();

  await button(page, "Link anlegen").click();
  await page.getByText("Diesen Link siehst du nur jetzt.").waitFor();
  const first = await shownLink(page);
  await button(page, "Link kopieren").click();
  await page.getByText("Link kopiert.").waitFor();
  assert.equal(await page.evaluate(() => navigator.clipboard.readText()), first);
  for (let tries = 0; (await subscribe(first)).names.length === 0 && tries < 50; tries += 1) {
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  assert.deepEqual(await subscribe(first), { status: 200, names: ["Winterklang"] });
  await page.getByText("So geht es: iPhone und iPad").click();
  await page.getByText("Wähle „Kalenderabonnement hinzufügen“.").waitFor();

  // Nach dem Neuladen kennt ihn niemand mehr, er gilt aber weiter.
  await page.reload();
  await page.getByText("Dein Link gilt seit").waitFor();
  assert.equal(await card(page).count(), 0);
  assert.equal(await page.getByText(first).count(), 0);

  await button(page, "Link erneuern").click();
  await button(page, "Abbrechen").click();
  assert.equal((await subscribe(first)).status, 200);
  await button(page, "Link erneuern").click();
  await confirm(page, "Erneuern");
  await card(page).waitFor();
  const second = await shownLink(page);
  assert.equal((await subscribe(first)).status, 404);
  assert.equal((await subscribe(second)).status, 200);

  await button(page, "Link abschalten").click();
  await confirm(page, "Abschalten");
  await page.getByText("Der Link gilt nicht mehr.").waitFor();
  await button(page, "Link anlegen").waitFor();
  assert.equal(await card(page).count(), 0);
  assert.equal((await subscribe(second)).status, 404);

  // Selbst das ausführlichste Protokoll verrät keinen Link.
  assert.match(server.log(), /DEBUG|INFO/);
  for (const link of [first, second]) {
    assert.equal(server.log().includes(link.match(/calendar\/(\w+)\.ics/)[1]), false);
  }
}, { serve: serveWithDebugLog });

scenario("Ohne Verbindung bleibt der neue Link stehen", async ({ open, context, server }) => {
  const page = await open();
  await setUp(page, server);
  await openAccount(page);
  await button(page, "Link anlegen").click();
  const link = await shownLink(page);
  await page.evaluate(() => navigator.serviceWorker.ready);
  await context.setOffline(true);
  await server.halt();
  await page.getByText("Du bist offline.").waitFor();
  assert.equal(await button(page, "Link erneuern").count(), 0);
  await page.getByText(link).waitFor();
}, { serve: serveApp });

scenario("Geht nur die Antwort verloren, lässt sich der Link erneuern", async ({ open, server }) => {
  const page = await open();
  await setUp(page, server);
  await openAccount(page);
  await page.route("**/api/calendar-link", async (route) => {
    if (route.request().method() !== "POST") return route.fallback();
    await route.fetch();
    await route.abort();
  });
  await button(page, "Link anlegen").click();
  await page.getByText("Dein Link gilt seit").waitFor();
  await button(page, "Link erneuern").click();
  await confirm(page, "Erneuern");
  await page.getByRole("dialog").getByText("Der Server hat nicht geantwortet.").waitFor();
  await page.unroute("**/api/calendar-link");
  await confirm(page, "Erneuern");
  assert.equal((await subscribe(await shownLink(page))).status, 200);
}, { serve: serveApp });

scenario("Kalender-Link auf dem Handy", async ({ open, server }) => {
  const page = await open();
  await setUp(page, server);
  await openAccount(page);
  await assertFitsPhone(page);
  await button(page, "Link anlegen").click();
  await page.getByText("So geht es: Outlook").click();
  await page.getByText("Dein Link gilt seit").waitFor();
  await assertFitsPhone(page);
}, { serve: serveApp, viewport: { width: 360, height: 740 } });
