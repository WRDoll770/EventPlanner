// Klicktests für die Nutzerverwaltung mit dem echten Server.
import assert from "node:assert/strict";

import { PASSWORD, assertFitsPhone, button, createAccount, createProject, heading, nav, scenario, serveApp, setUp, signIn } from "./browser.mjs";

const dialog = (page) => page.getByRole("dialog");
const switchOf = (page, name, permission) =>
  page.getByRole("group", { name: `Rechte von ${name}` }).getByLabel(permission);

/** Wartet, bis der Server die Änderung bestätigt hat. */
async function toggle(page, name, permission) {
  const answer = page.waitForResponse((response) => response.url().endsWith("/api/accounts/permission"));
  await switchOf(page, name, permission).click();
  assert.equal((await answer).status(), 204);
}

async function create(page, name) {
  await button(page, "Neue Person").click();
  await page.getByLabel("Name", { exact: true }).fill(name);
  await page.getByLabel("Passwort, mindestens 12 Zeichen").fill(PASSWORD);
  await page.getByLabel("Passwort wiederholen").fill(PASSWORD);
  await button(page, "Anlegen").click();
}

scenario("Konto anlegen und Rechte schalten, sie gelten sofort", async ({ open, server, anotherBrowser }) => {
  const page = await open();
  await setUp(page, server);
  await nav(page, "Personen");
  await heading(page, "Personen").waitFor();
  await page.getByRole("heading", { name: "Kim (du)" }).waitFor();
  await page.getByText("Darf alles, auch ohne einzelne Rechte.").waitFor();
  // Den lokalen Admin kann niemand sperren, und niemand wird hier zum Admin.
  assert.equal(await page.getByRole("button", { name: /Sperren/ }).count(), 0);
  assert.equal(await page.getByRole("checkbox").count(), 0);

  await create(page, "kim");
  await dialog(page).getByText("Diesen Namen gibt es schon.").waitFor();
  await page.getByLabel("Name", { exact: true }).fill("Alex");
  await button(page, "Anlegen").click();
  await dialog(page).waitFor({ state: "detached" });
  await page.getByRole("heading", { name: "Alex" }).waitFor();
  assert.equal(await page.getByRole("checkbox").count(), 5);
  assert.equal(await page.getByRole("checkbox", { checked: true }).count(), 0);

  await toggle(page, "Alex", "Projekte bearbeiten");
  const alex = await (await anotherBrowser()).open();
  await signIn(alex, "Alex");
  await createProject(alex, { name: "Stadtfest" });
  await alex.getByText("Alles ist auf dem Server").waitFor();

  // Alex bleibt verbunden, das nächste Speichern lehnt der Server schon ab.
  await toggle(page, "Alex", "Projekte bearbeiten");
  await nav(alex, "Projekte");
  await createProject(alex, { name: "Hafenkonzert" });
  await alex.getByText("Dafür fehlt das Recht „Projekte bearbeiten“.").waitFor();

  await toggle(page, "Alex", "Material bearbeiten");
  await page.reload();
  await switchOf(page, "Alex", "Material bearbeiten").waitFor();
  assert.equal(await switchOf(page, "Alex", "Material bearbeiten").isChecked(), true);
  assert.equal(await switchOf(page, "Alex", "Projekte bearbeiten").isChecked(), false);

  await page.getByText("Protokoll: wer wann").click();
  await page.getByText("Kim hat Alex „Material bearbeiten“ gegeben").waitFor();
  await page.getByText("Kim hat Alex „Projekte bearbeiten“ entzogen").waitFor();
  assert.equal(await button(page, "Ältere anzeigen").count(), 0);
  await toggle(page, "Alex", "Konflikte entscheiden");
  await page.getByText("Kim hat Alex „Konflikte entscheiden“ gegeben").waitFor();
}, { serve: serveApp });

scenario("Gesperrte Personen fliegen raus und kommen erst nach dem Entsperren wieder rein", async ({ open, server, anotherBrowser }) => {
  const page = await open();
  await setUp(page, server);
  await createAccount(page, "Alex");
  await createAccount(page, "Robin");
  const alex = await (await anotherBrowser()).open();
  await signIn(alex, "Alex");
  await alex.getByText("Alles ist auf dem Server").waitFor();

  await nav(page, "Personen");
  await page.getByLabel("Personen durchsuchen").fill("ALE");
  await page.getByRole("heading", { name: "Robin" }).waitFor({ state: "detached" });
  await button(page, "Sperren: Alex").click();
  await dialog(page).getByText("wird auf allen Geräten abgemeldet").waitFor();
  await dialog(page).getByRole("button", { name: "Sperren" }).click();
  await page.getByText("Gesperrt", { exact: true }).waitFor();
  await alex.getByText("Du bist nicht mehr angemeldet.").waitFor();
  await button(alex, "Neu anmelden").click();
  await signIn(alex, "Alex");
  await alex.getByText("Dieses Konto ist gesperrt.").waitFor();

  await button(page, "Entsperren: Alex").click();
  await button(page, "Sperren: Alex").waitFor();
  await button(alex, "Anmelden").click();
  await heading(alex, "Projekte").waitFor();

  await page.getByLabel("Personen durchsuchen").fill("niemand");
  await page.getByText("Niemand heißt so.").waitFor();
}, { serve: serveApp });

scenario("Ohne Adminstatus oder ohne Verbindung ist die Verwaltung zu", async ({ open, context, server, anotherBrowser }) => {
  const page = await open();
  await setUp(page, server);
  await createAccount(page, "Alex");
  const alex = await (await anotherBrowser()).open();
  await signIn(alex, "Alex");
  await alex.getByText("Alles ist auf dem Server").waitFor();
  assert.equal(await alex.getByRole("link", { name: "Personen" }).count(), 0);
  await alex.evaluate(() => { location.hash = "#/personen"; });
  await alex.getByText("verwalten nur Admins").waitFor();
  for (const path of ["accounts", "accounts/permission-log"]) {
    assert.equal(await alex.evaluate(async (path) => (await fetch(`api/${path}`)).status, path), 403);
  }

  await nav(page, "Personen");
  await switchOf(page, "Alex", "Projekte bearbeiten").waitFor();
  // Scheitert eine Änderung, zeigt der Haken weiter, was auf dem Server gilt.
  await page.route("**/api/accounts/permission", (route) => route.abort());
  await switchOf(page, "Alex", "Projekte bearbeiten").click();
  await page.getByText("Das Recht ist nicht geändert.").waitFor();
  assert.equal(await switchOf(page, "Alex", "Projekte bearbeiten").isChecked(), false);

  await page.evaluate(() => navigator.serviceWorker.ready);
  await context.setOffline(true);
  await server.halt();
  await page.getByText("Du bist offline.").waitFor();
  await page.reload();
  await page.getByText("Du bist offline.").waitFor();
  assert.equal(await page.getByRole("checkbox").count(), 0);
  await context.setOffline(false);
  await server.restart();
  await page.evaluate(() => dispatchEvent(new Event("online")));
  await switchOf(page, "Alex", "Projekte bearbeiten").waitFor();
}, { serve: serveApp });

scenario("Personen auf dem Handy", async ({ open, server }) => {
  const page = await open();
  await setUp(page, server);
  await createAccount(page, "Alex");
  await nav(page, "Personen");
  await switchOf(page, "Alex", "Projekte bearbeiten").waitFor();
  await assertFitsPhone(page);
  await page.getByText("Protokoll: wer wann").click();
  await page.getByText("Noch hat niemand ein Recht geändert.").waitFor();
  await button(page, "Neue Person").click();
  await assertFitsPhone(page);
}, { serve: serveApp, viewport: { width: 360, height: 740 } });
