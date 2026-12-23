// Klicktests für die Anzeige der Version, mit und ohne Verbindung.
import assert from "node:assert/strict";

import { assertFitsPhone, button, heading, scenario, serveApp, setUp, signOut } from "./browser.mjs";

const OWN = /^Version \d+\.\d+\.\d+ \(([0-9a-f]{7}|Commit unbekannt)\)$/;
const UNKNOWN = "Gerade nicht bekannt";

/** Die Angabe neben dieser Überschrift, sobald sie zu `expected` passt. */
async function shown(page, name, expected) {
  const value = page.locator(".facts > div").filter({ hasText: name }).locator("dd");
  await value.filter({ hasText: expected }).waitFor();
  return value.innerText();
}

const open = async (page) => {
  const link = page.getByRole("link", { name: OWN });
  const own = (await link.innerText()).replace("Version ", "");
  await link.click();
  await heading(page, "Version").waitFor();
  return own;
};

scenario("Ohne Server steht die eigene Version da, die des Servers ist nicht bekannt", async ({ open: openPage, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  const page = await openPage();
  const own = await open(page);
  // Ohne Angabe beim Bauen sagt die Seite, dass der Commit fehlt.
  const commit = process.env.EP_COMMIT?.slice(0, 7) || "Commit unbekannt";
  assert.ok(own.endsWith(`(${commit})`), own);
  assert.equal(await shown(page, "Diese Website", own), own);
  await shown(page, "Verbundener Server", UNKNOWN);
  await assertFitsPhone(page);

  await button(page, "Beides kopieren").click();
  await page.getByText("Versionen kopiert.").waitFor();
  const copied = await page.evaluate(() => navigator.clipboard.readText());
  assert.equal(copied, `Diese Website: ${own}\nVerbundener Server: nicht bekannt`);
}, { viewport: { width: 360, height: 740 } });

scenario("Mit Server stehen beide Versionen da, offline nur noch die eigene", async ({ open: openPage, server }) => {
  const page = await openPage();
  await heading(page, "Server einrichten").waitFor();
  // Vor der Anmeldung verrät die Seite nichts über den Stand.
  assert.equal(await page.getByText(/Version|Commit/).count(), 0);
  await setUp(page, server);
  const own = await open(page);
  await shown(page, "Verbundener Server", /^\d+\.\d+\.\d+ \(/);

  await server.halt();
  await shown(page, "Verbundener Server", UNKNOWN);
  assert.equal(await shown(page, "Diese Website", own), own);
  await server.restart();
  await shown(page, "Verbundener Server", /^\d+\.\d+\.\d+ \(/);

  await signOut(page, "Abmelden");
  assert.equal(await page.getByText(/Version|Commit/).count(), 0);
  assert.equal(await page.evaluate(async () => (await fetch("api/version")).status), 401);
}, { serve: serveApp });

scenario("Ist der Server ein anderer Stand, zeigt die Seite das", async ({ open: openPage, context, server }) => {
  await context.route("**/api/version", (route) => route.fulfill({ json: { version: "9.8.7", commit: "5d6e7f8" } }));
  const page = await openPage();
  await setUp(page, server);
  const own = await open(page);
  await shown(page, "Verbundener Server", "9.8.7 (5d6e7f8)");
  assert.equal(await shown(page, "Diese Website", own), own);
  // Mit Service Worker käme die Anfrage am Test vorbei.
}, { serve: serveApp, serviceWorkers: "block" });
