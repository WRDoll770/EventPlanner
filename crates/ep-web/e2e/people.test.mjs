// Klicktests für die Nutzerverwaltung mit dem echten Server.
import assert from "node:assert/strict";

import { PASSWORD, assertFitsPhone, button, createAccount, createProject, heading, nav, scenario, serveApp, setUp, signIn, openHint } from "./browser.mjs";

const dialog = (page) => page.getByRole("dialog");
const switchOf = (page, name, permission) =>
  page.getByRole("group", { name: `Rechte von ${name}` }).getByLabel(permission, { exact: true });

/** Wartet, bis der Server die Änderung bestätigt hat. */
async function toggle(page, name, permission) {
  const answer = page.waitForResponse((response) => response.url().endsWith("/api/accounts/permission"));
  await switchOf(page, name, permission).click();
  assert.equal((await answer).status(), 204);
}

async function create(page, name) {
  await button(page, "Neue Person").click();
  await page.getByLabel("Name", { exact: true }).fill(name);
  await page.getByLabel("Neues Passwort, mindestens 12 Zeichen").fill(PASSWORD);
  await page.getByLabel("Neues Passwort wiederholen").fill(PASSWORD);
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
  assert.equal(await page.getByRole("checkbox").count(), 22);
  assert.equal(await page.getByRole("checkbox", { checked: true }).count(), 0);

  await toggle(page, "Alex", "Projekte lesen");
  await toggle(page, "Alex", "Projekte schreiben");
  const alex = await (await anotherBrowser()).open();
  await signIn(alex, "Alex");
  await createProject(alex, { name: "Stadtfest" });
  await alex.getByText("Alles ist auf dem Server").waitFor();

  // Alex bleibt verbunden, das nächste Speichern lehnt der Server schon ab.
  await toggle(page, "Alex", "Projekte schreiben");
  await nav(alex, "Projekte");
  await createProject(alex, { name: "Hafenkonzert" });
  await openHint(alex, "Abgelehnte Änderungen");
  await alex.getByText("Dafür fehlt das Recht „Projekte schreiben“.").waitFor();

  await toggle(page, "Alex", "Material schreiben");
  await page.reload();
  await switchOf(page, "Alex", "Material schreiben").waitFor();
  assert.equal(await switchOf(page, "Alex", "Material schreiben").isChecked(), true);
  assert.equal(await switchOf(page, "Alex", "Projekte schreiben").isChecked(), false);

  await page.getByText("Protokoll: wer wann").click();
  await page.getByText("Kim hat Alex „Material schreiben“ gegeben").waitFor();
  await page.getByText("Kim hat Alex „Projekte schreiben“ entzogen").waitFor();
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
  // Gesperrte stehen ganz unten, auch nach dem Neuladen der Liste.
  await page.getByLabel("Personen durchsuchen").fill("");
  const names = () => page.locator(".person h2").allTextContents();
  await page.getByRole("heading", { name: "Robin" }).waitFor();
  assert.deepEqual(await names(), ["Kim (du)", "Robin", "Alex"]);
  await page.reload();
  await page.getByRole("heading", { name: "Robin" }).waitFor();
  assert.deepEqual(await names(), ["Kim (du)", "Robin", "Alex"]);
  await alex.getByText("Du bist nicht mehr angemeldet.").waitFor();
  await button(alex, "Neu anmelden").click();
  await signIn(alex, "Alex");
  await alex.getByText("Dieses Konto ist gesperrt.").waitFor();

  await button(page, "Entsperren: Alex").click();
  await button(page, "Sperren: Alex").waitFor();
  assert.deepEqual(await names(), ["Alex", "Kim (du)", "Robin"]);
  await page.locator("button:focus", { hasText: "Sperren" }).waitFor();
  await button(alex, "Anmelden").click();
  await heading(alex, "Projekte").waitFor();

  await page.getByLabel("Personen durchsuchen").fill("niemand");
  await page.getByText("Niemand heißt so.").waitFor();
}, { serve: serveApp });

async function fillNewPassword(page, password, repeated = password) {
  await page.getByLabel("Neues Passwort, mindestens 12 Zeichen").fill(password);
  await page.getByLabel("Neues Passwort wiederholen").fill(repeated);
}

scenario("Eigenes Passwort ändern meldet die anderen Geräte ab", async ({ open, context, server, anotherBrowser }) => {
  const page = await open();
  await setUp(page, server);
  const other = await (await anotherBrowser()).open();
  await signIn(other, "Kim");
  await other.getByText("Alles ist auf dem Server").waitFor();

  await page.getByRole("link", { name: "Mein Konto: Kim" }).click();
  await heading(page, "Mein Konto").waitFor();
  const changed = "ein-ganz-anderes-passwort";
  await page.getByLabel("Bisheriges Passwort").fill("das-ist-falsch-1");
  await fillNewPassword(page, changed, "vertippt");
  await button(page, "Passwort ändern").click();
  await page.getByText("Die Passwörter sind verschieden.").waitFor();
  await fillNewPassword(page, "kurz");
  await button(page, "Passwort ändern").click();
  await page.getByText("muss 12 bis 256 Zeichen lang sein").waitFor();
  await fillNewPassword(page, changed);
  await button(page, "Passwort ändern").click();
  await page.getByText("Das bisherige Passwort ist falsch.").waitFor();
  await page.getByLabel("Bisheriges Passwort").fill(PASSWORD);
  await button(page, "Passwort ändern").click();
  await page.getByText("Passwort geändert.").waitFor();
  assert.equal(await page.getByLabel("Bisheriges Passwort").inputValue(), "");

  await other.evaluate(() => dispatchEvent(new Event("online")));
  await button(other, "Neu anmelden").click();
  await signIn(other, "Kim");
  await other.getByText("Name oder Passwort ist falsch.").waitFor();
  await signIn(other, "Kim", changed);
  await heading(other, "Projekte").waitFor();

  await page.evaluate(() => navigator.serviceWorker.ready);
  await context.setOffline(true);
  await server.halt();
  await page.getByText("Du bist offline.").waitFor();
  assert.equal(await page.getByLabel("Bisheriges Passwort").count(), 0);
}, { serve: serveApp });

scenario("Admins setzen anderen ein neues Passwort", async ({ open, server, anotherBrowser }) => {
  const page = await open();
  await setUp(page, server);
  await createAccount(page, "Alex");
  const alex = await (await anotherBrowser()).open();
  await signIn(alex, "Alex");
  await alex.getByText("Alles ist auf dem Server").waitFor();

  await nav(page, "Personen");
  await button(page, "Neues Passwort: Alex").waitFor();
  // Der lokale Admin bekommt nur auf dem Server selbst ein neues.
  await page.getByText("ep-server reset-admin-password").waitFor();
  assert.equal(await page.getByRole("button", { name: /^Neues Passwort/ }).count(), 1);
  await button(page, "Neues Passwort: Alex").click();
  const changed = "neues-passwort-fuer-alex";
  await fillNewPassword(page, changed);
  await button(page, "Speichern").click();
  await page.getByText("Alex hat ein neues Passwort.").waitFor();

  await alex.evaluate(() => dispatchEvent(new Event("online")));
  await button(alex, "Neu anmelden").click();
  await signIn(alex, "Alex");
  await alex.getByText("Name oder Passwort ist falsch.").waitFor();
  await signIn(alex, "Alex", changed);
  await heading(alex, "Projekte").waitFor();
}, { serve: serveApp });

scenario("Wer über Keycloak kommt, hat hier kein Passwort", async ({ open, server }) => {
  const page = await open();
  await setUp(page, server);
  await page.getByText("Alles ist auf dem Server").waitFor();
  // Nur die eine Angabe ist nachgestellt, der echte Server hat hier kein Keycloak.
  await page.route("**/api/session", async (route) => {
    const response = await route.fetch();
    await route.fulfill({ response, json: { ...(await response.json()), is_local: false } });
  });
  await page.getByRole("link", { name: "Mein Konto: Kim" }).click();
  await page.getByText("Du meldest dich über Keycloak an.").waitFor();
  assert.equal(await page.getByLabel("Bisheriges Passwort").count(), 0);
}, { serve: serveApp, serviceWorkers: "block" });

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
  await switchOf(page, "Alex", "Projekte schreiben").waitFor();
  // Scheitert eine Änderung, zeigt der Haken weiter, was auf dem Server gilt.
  await page.route("**/api/accounts/permission", (route) => route.abort());
  await switchOf(page, "Alex", "Projekte schreiben").click();
  await page.getByText("Das Recht ist nicht geändert.").waitFor();
  assert.equal(await switchOf(page, "Alex", "Projekte schreiben").isChecked(), false);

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
  await switchOf(page, "Alex", "Projekte schreiben").waitFor();
}, { serve: serveApp });

scenario("Personen auf dem Handy", async ({ open, server }) => {
  const page = await open();
  await setUp(page, server);
  await createAccount(page, "Alex", []);
  await nav(page, "Personen");
  await switchOf(page, "Alex", "Projekte schreiben").waitFor();
  await assertFitsPhone(page);
  await page.getByText("Protokoll: wer wann").click();
  await page.getByText("Noch hat niemand ein Recht geändert.").waitFor();
  await button(page, "Neue Person").click();
  await assertFitsPhone(page);
  await button(page, "Abbrechen").click();
  await page.getByRole("link", { name: "Mein Konto: Kim" }).click();
  await page.getByLabel("Bisheriges Passwort").waitFor();
  await assertFitsPhone(page);
}, { serve: serveApp, viewport: { width: 360, height: 740 } });

scenario("Ein temporäres Passwort muss vor allem anderen ersetzt werden", async ({ open, server, anotherBrowser }) => {
  const page = await open();
  await setUp(page, server);
  await nav(page, "Personen");
  await button(page, "Neue Person").click();
  await page.getByLabel("Name", { exact: true }).fill("Alex");
  await fillNewPassword(page, PASSWORD);
  const temporary = page.getByLabel("Temporäres Passwort");
  assert.equal(await temporary.isChecked(), false);
  await temporary.check();
  await button(page, "Anlegen").click();
  await dialog(page).waitFor({ state: "detached" });

  const alex = await (await anotherBrowser()).open();
  await signIn(alex, "Alex");
  await heading(alex, "Eigenes Passwort setzen").waitFor();
  await assertFitsPhone(alex);
  // Gerade erst eingetippt, also nicht noch einmal gefragt.
  assert.equal(await alex.getByLabel("Temporäres Passwort").count(), 0);
  await fillNewPassword(alex, PASSWORD);
  await button(alex, "Speichern und weiter").click();
  await alex.getByText("Bitte nimm ein anderes Passwort als das temporäre.").waitFor();

  // Neu laden führt nicht daran vorbei.
  await alex.reload();
  await heading(alex, "Eigenes Passwort setzen").waitFor();
  await button(alex, "Abmelden").click();
  await heading(alex, "Anmelden").waitFor();
  await signIn(alex, "Alex");
  await heading(alex, "Eigenes Passwort setzen").waitFor();
  await alex.reload();
  const own = "nur-alex-kennt-das-hier";
  await alex.getByLabel("Temporäres Passwort").fill("das-ist-falsch-1");
  await fillNewPassword(alex, own);
  await button(alex, "Speichern und weiter").click();
  await alex.getByText("Das bisherige Passwort ist falsch.").waitFor();
  await alex.getByLabel("Temporäres Passwort").fill(PASSWORD);
  await button(alex, "Speichern und weiter").click();
  await heading(alex, "Projekte").waitFor();
  await alex.getByText("Alles ist auf dem Server").waitFor();

  // Auch ein zurückgesetztes Passwort kann temporär sein.
  await button(page, "Neues Passwort: Alex").click();
  await fillNewPassword(page, PASSWORD);
  await page.getByLabel("Temporäres Passwort").check();
  await button(page, "Speichern").click();
  await page.getByText("Alex hat ein neues Passwort.").waitFor();
  await alex.evaluate(() => dispatchEvent(new Event("online")));
  await button(alex, "Neu anmelden").click();
  await signIn(alex, "Alex");
  await heading(alex, "Eigenes Passwort setzen").waitFor();
  await fillNewPassword(alex, own);
  await button(alex, "Speichern und weiter").click();
  await heading(alex, "Projekte").waitFor();
}, { serve: serveApp });

scenario("Gelöschte Personen kommen nicht mehr hinein, ihre Einträge bleiben", async ({ open, server, anotherBrowser }) => {
  const page = await open();
  await setUp(page, server);
  await createAccount(page, "Alex");
  await nav(page, "Personen");
  await toggle(page, "Alex", "Projekte schreiben");
  const alex = await (await anotherBrowser()).open();
  await signIn(alex, "Alex");
  await createProject(alex, { name: "Stadtfest", location: "Rathausplatz" });
  // Erst eine Änderung ergibt einen Verlauf, und darin steht der Name.
  await button(alex, "Bearbeiten").click();
  await dialog(alex).getByLabel("Location").fill("Marktplatz");
  await button(alex, "Speichern").click();
  await dialog(alex).waitFor({ state: "detached" });
  await alex.getByText("Alles ist auf dem Server").waitFor();

  // Nicht bei der eigenen Person, die hier auch der lokale Admin ist.
  assert.equal(await page.getByRole("button", { name: /^Löschen/ }).count(), 1);
  await button(page, "Löschen: Alex").click();
  await dialog(page).getByText("wird auf allen Geräten abgemeldet").waitFor();
  await dialog(page).getByRole("button", { name: "Abbrechen" }).click();
  await dialog(page).waitFor({ state: "detached" });
  await assertFitsPhone(page);
  await button(page, "Löschen: Alex").click();
  await dialog(page).getByRole("button", { name: "Löschen" }).click();
  await page.getByText("Alex ist gelöscht.").waitFor();
  await page.getByRole("heading", { name: "Alex" }).waitFor({ state: "detached" });

  await alex.getByText("Du bist nicht mehr angemeldet.").waitFor();
  await button(alex, "Neu anmelden").click();
  await signIn(alex, "Alex");
  await alex.getByText("Name oder Passwort ist falsch.").waitFor();

  // Neu geladen, damit nicht nur die Meldung vom Löschen noch den Namen zeigt.
  await page.reload();
  await nav(page, "Projekte");
  await page.getByText("Stadtfest").first().click();
  await heading(page, "Stadtfest").waitFor();
  await button(page, "Verlauf von Location").click();
  await dialog(page).getByText(/Alex/).first().waitFor();
  await dialog(page).getByRole("button", { name: "Schließen" }).click();

  // Der Name ist wieder frei.
  await createAccount(page, "Alex");
}, { serve: serveApp });
