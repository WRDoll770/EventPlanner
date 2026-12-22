// Klicktests zum Einrichten von Keycloak, soweit sie ohne Keycloak gehen. Den
// ganzen Weg prüft keycloak.mjs.
import assert from "node:assert/strict";

import { assertFitsPhone, button, createAccount, fillSetUp, heading, nav, scenario, serveApp, setUp, signIn } from "./browser.mjs";

const SECRET = "geheimnis-nur-fuer-diesen-test";
const REFUSING = "http://127.0.0.1:1/realms/team";
const dialog = (page) => page.getByRole("dialog");

const openPage = async (page) => {
  await nav(page, "Personen");
  await page.getByRole("link", { name: "Anmeldung über Keycloak" }).click();
  await heading(page, "Anmeldung über Keycloak").waitFor();
};

async function enter(page, { issuer = REFUSING, secret = SECRET, accessRole = "planner" } = {}) {
  await button(page, "Eintragen").click();
  await page.getByLabel("Adresse des Realms").fill(issuer);
  await page.getByLabel("Name des Clients").fill("event-planner");
  await page.getByLabel("Client-Secret").fill(secret);
  await page.getByLabel("Zugangsrolle").fill(accessRole);
  await page.getByLabel("Adminrolle").fill("planner-admin");
  await button(page, "Speichern").click();
}

scenario("Nach der Ersteinrichtung geht es auf Wunsch gleich mit Keycloak weiter", async ({ open, server }) => {
  const page = await open();
  await fillSetUp(page, server);
  await heading(page, "Der Server ist eingerichtet").waitFor();
  await assertFitsPhone(page);
  await button(page, "Keycloak einrichten").click();
  await heading(page, "Anmeldung über Keycloak").waitFor();
  await page.getByText("Nicht eingerichtet").waitFor();
  await page.getByText(`${server.url}api/oidc/callback`).waitFor();
  await assertFitsPhone(page);
  await button(page, "Eintragen").click();
  await assertFitsPhone(page);
}, { serve: serveApp, viewport: { width: 360, height: 740 } });

scenario("Angaben speichern und testen, das Secret erscheint nie wieder", async ({ open, server }) => {
  const page = await open();
  await setUp(page, server);
  await openPage(page);
  await enter(page, { secret: "", accessRole: " " });
  await dialog(page).getByText("Bitte trag das Client-Secret ein.").waitFor();
  await dialog(page).getByText("Bitte trag die Zugangsrolle ein.").waitFor();
  await page.getByLabel("Client-Secret").fill(SECRET);
  await page.getByLabel("Zugangsrolle").fill("planner");
  await page.getByLabel("Adresse des Realms").fill("login.example.com");
  await button(page, "Speichern").click();
  await dialog(page).getByText("Die Adresse des Anbieters muss mit https:// beginnen").waitFor();
  await page.getByLabel("Adresse des Realms").fill(REFUSING);
  await button(page, "Speichern").click();
  await dialog(page).waitFor({ state: "detached" });
  await page.getByText("Gespeichert", { exact: true }).waitFor();
  assert.equal(await button(page, "Aktivieren").count(), 0);

  await button(page, "Testen").click();
  await page.getByText("Die Adresse des Anbieters ist nicht erreichbar.").waitFor();
  assert.equal(await page.getByRole("link", { name: "Zur Probeanmeldung" }).count(), 0);

  await page.reload();
  await button(page, "Ändern").click();
  assert.equal(await page.getByLabel("Client-Secret").inputValue(), "");
  assert.equal((await page.content()).includes(SECRET), false);
  assert.equal(await page.evaluate(async () => (await fetch("api/oidc/settings")).text()).then((text) => text.includes(SECRET)), false);
  // Ohne neues Secret bleibt das alte, aber nur bei derselben Adresse.
  await page.getByLabel("Name des Clients").fill("planner");
  await button(page, "Speichern").click();
  await dialog(page).waitFor({ state: "detached" });
  await page.getByText("Gespeichert, wird nicht mehr angezeigt").waitFor();
  await button(page, "Ändern").click();
  await page.getByLabel("Adresse des Realms").fill("https://login.example.com/realms/team");
  await button(page, "Speichern").click();
  await dialog(page).getByText("Bitte gib auch das Client-Secret neu ein.").waitFor();
}, { serve: serveApp });

scenario("Nur der lokale Admin kommt an die Einstellungen", async ({ open, server, anotherBrowser }) => {
  const page = await open();
  await setUp(page, server);
  await createAccount(page, "Alex");
  const alex = await (await anotherBrowser()).open();
  await signIn(alex, "Alex");
  await alex.getByText("Alles ist auf dem Server").waitFor();
  await alex.evaluate(() => { location.hash = "#/keycloak"; });
  await alex.getByText("Das darf nur der lokale Admin").waitFor();
  await alex.getByText("Deshalb gilt das auch für Admins aus Keycloak.").waitFor();
  assert.equal(await button(alex, "Eintragen").count(), 0);
}, { serve: serveApp });

scenario("Ohne Verbindung ist die Einrichtung zu, offene Eingaben bleiben", async ({ open, context, server }) => {
  const page = await open();
  await setUp(page, server);
  await openPage(page);
  await button(page, "Eintragen").click();
  await page.getByLabel("Name des Clients").fill("event-planner");
  await page.evaluate(() => navigator.serviceWorker.ready);
  await context.setOffline(true);
  await server.halt();
  await page.getByText("Du bist offline.").waitFor();
  assert.equal(await page.getByLabel("Name des Clients").inputValue(), "event-planner");
  assert.equal(await page.getByText("1. In Keycloak vorbereiten").count(), 0);
}, { serve: serveApp });
