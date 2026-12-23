// Klicktest für den ganzen Weg mit einem echten Keycloak: einrichten, testen,
// aktivieren, anmelden, abschalten. Er läuft nicht mit den anderen, sondern mit
// npm run keycloak.
//
// Keycloak startet in Docker. Liegt es entpackt auf dem Rechner, geht es mit
// EP_TEST_KEYCLOAK_HOME=/pfad/zu/keycloak auch ohne. Alle Konten sind erfunden.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { cpSync, mkdirSync, readFileSync } from "node:fs";
import { after, before } from "node:test";
import { fileURLToPath } from "node:url";

import { button, fillSetUp, heading, scenario, serveApp } from "./browser.mjs";

const SCRIPTS = fileURLToPath(new URL("../../../scripts/", import.meta.url));
const CONTAINER = "event-planner-click-test-keycloak";
const REALM = "http://localhost:18180/realms/team";
// Nur diese Adresse kennt der Client in scripts/keycloak/team.json.
const LISTEN = "127.0.0.1:18081";
const ADMIN_PASSWORD = "nur-fuer-diesen-test";
const ADMIN = { KC_BOOTSTRAP_ADMIN_USERNAME: "admin", KC_BOOTSTRAP_ADMIN_PASSWORD: ADMIN_PASSWORD };
const OPTIONS = ["start-dev", "--import-realm", "--db=dev-mem"];

let stopKeycloak;
before(async () => {
  const home = process.env.EP_TEST_KEYCLOAK_HOME;
  if (home) {
    mkdirSync(`${home}/data/import`, { recursive: true });
    cpSync(`${SCRIPTS}keycloak/team.json`, `${home}/data/import/team.json`);
    // Als eigene Gruppe, denn das Skript startet Java als weiteren Prozess.
    const keycloak = spawn(`${home}/bin/kc.sh`, [...OPTIONS, "--http-port", "18180"], {
      detached: true, stdio: "ignore", env: { ...process.env, ...ADMIN },
    });
    stopKeycloak = () => process.kill(-keycloak.pid);
  } else {
    const version = readFileSync(`${SCRIPTS}keycloak-version.txt`, "utf8").trim();
    execFileSync("docker", [
      "run", "--detach", "--name", CONTAINER, "--publish", "127.0.0.1:18180:8080",
      ...Object.entries(ADMIN).flatMap(([name, value]) => ["--env", `${name}=${value}`]),
      "--volume", `${SCRIPTS}keycloak:/opt/keycloak/data/import:ro`,
      `quay.io/keycloak/keycloak:${version}`, ...OPTIONS,
    ]);
    stopKeycloak = () => execFileSync("docker", ["rm", "--force", CONTAINER]);
  }
  for (let attempt = 0; attempt < 120; attempt++) {
    const answer = await fetch(`${REALM}/.well-known/openid-configuration`).catch(() => null);
    if (answer?.ok) return;
    await new Promise((resolve) => setTimeout(resolve, 1000));
  }
  throw new Error("Keycloak antwortet nicht");
});
after(() => stopKeycloak?.());

// So lange löst ein zweites Öffnen keine Nachfrage aus.
const OPENING_PAUSE = 10_000;

/** Gibt die Adminrolle in Keycloak mit `POST` und entzieht sie mit `DELETE`. */
async function changeAdminRole(method, name) {
  const base = "http://localhost:18180";
  const login = await fetch(`${base}/realms/master/protocol/openid-connect/token`, {
    method: "POST",
    body: new URLSearchParams({ grant_type: "password", client_id: "admin-cli", username: "admin", password: ADMIN_PASSWORD }),
  });
  const headers = { authorization: `Bearer ${(await login.json()).access_token}`, "content-type": "application/json" };
  const get = async (path) => (await fetch(`${base}/admin/realms/team/${path}`, { headers })).json();
  const [user] = await get(`users?username=${name}&exact=true`);
  const role = await get("roles/planner-admin");
  const answer = await fetch(`${base}/admin/realms/team/users/${user.id}/role-mappings/realm`, {
    method, headers, body: JSON.stringify([role]),
  });
  assert.equal(answer.status, 204);
}

const dialog = (page) => page.getByRole("dialog");
const badge = (page, text) => page.locator(".badge").getByText(text, { exact: true });

async function change(page, entries) {
  await page.getByRole("button", { name: /^(Eintragen|Ändern)$/ }).click();
  for (const [label, value] of Object.entries(entries)) await page.getByLabel(label).fill(value);
  await button(page, "Speichern").click();
  await dialog(page).waitFor({ state: "detached" });
}

/** Öffnet die Probeanmeldung. Sie läuft in einem neuen Tab. */
async function openTrial(page) {
  await button(page, "Testen").click();
  const opened = page.waitForEvent("popup");
  await page.getByRole("link", { name: "Zur Probeanmeldung" }).click();
  return opened;
}

async function signInAtKeycloak(page, name, password) {
  await page.locator("#username").fill(name);
  await page.locator("#password").fill(password);
  await page.locator("#kc-login").click();
}

scenario("Keycloak auf der Website einrichten, benutzen und abschalten", async ({ open, server, anotherBrowser }) => {
  const page = await open();
  await fillSetUp(page, server);
  await button(page, "Keycloak einrichten").click();
  await badge(page, "Nicht eingerichtet").waitFor();

  // Diese beiden Fehler zeigt nur Keycloak. Die Seite erklärt sie.
  await change(page, {
    "Adresse des Realms": REALM,
    "Name des Clients": "vertippt",
    "Client-Secret": "falsches-secret",
    Zugangsrolle: "vertippt",
    Adminrolle: "vertippt",
  });
  await badge(page, "Gespeichert").waitFor();
  let trial = await openTrial(page);
  await trial.getByText("Client not found").waitFor();
  await trial.close();
  await page.getByText("Keycloak zeigt einen Fehler?").click();
  await page.getByText("Der Client ist unbekannt.").waitFor();

  await button(page, "Ändern").click();
  await page.getByText("Weitere Angaben").click();
  await page.getByLabel("Name des Clients").fill("event-planner");
  await page.getByLabel("Rücksprungadressen").fill("https://plan.example.com/api/oidc/callback");
  await button(page, "Speichern").click();
  await dialog(page).waitFor({ state: "detached" });
  trial = await openTrial(page);
  await trial.getByText("Invalid parameter: redirect_uri").waitFor();
  await trial.close();

  await button(page, "Ändern").click();
  await page.getByText("Weitere Angaben").click();
  await page.getByLabel("Rücksprungadressen").fill(`${server.url}api/oidc/callback`);
  await button(page, "Speichern").click();
  await dialog(page).waitFor({ state: "detached" });
  trial = await openTrial(page);
  await signInAtKeycloak(trial, "robin", "robins-test-passwort");
  await trial.getByText("stimmt in den Einstellungen das Client-Secret nicht").waitFor();
  await trial.close();
  assert.equal(await button(page, "Aktivieren").count(), 0);

  // Keycloak kennt robin schon vom letzten Versuch und fragt nicht noch einmal.
  await change(page, { "Client-Secret": "nur-fuer-diesen-test" });
  trial = await openTrial(page);
  await trial.getByText("Im Token steht weder die Zugangsrolle „vertippt“ noch die Adminrolle").waitFor();
  await trial.close();
  assert.equal(await button(page, "Aktivieren").count(), 0);

  await change(page, { Zugangsrolle: "planner", Adminrolle: "planner-admin" });
  trial = await openTrial(page);
  await trial.getByText("Erkannter Name: robin").waitFor();
  await trial.close();
  await page.evaluate(() => dispatchEvent(new Event("focus")));
  await badge(page, "Getestet").waitFor();
  await page.getByText("Die Adminrolle ist vorhanden.").waitFor();
  await button(page, "Aktivieren").click();
  await badge(page, "Aktiv").waitFor();

  const robin = await (await anotherBrowser()).open();
  await robin.getByRole("link", { name: "Mit dem Konto deines Teams anmelden" }).click();
  await signInAtKeycloak(robin, "robin", "robins-test-passwort");
  await heading(robin, "Projekte").waitFor();
  await robin.getByText("Alles ist auf dem Server").waitFor();
  // Auch als Admin kommt robin nicht an die Einstellungen.
  await robin.getByRole("link", { name: "Personen" }).click();
  await robin.getByRole("link", { name: "Anmeldung über Keycloak" }).click();
  await robin.getByText("Das darf nur der lokale Admin").waitFor();

  // Rollen gelten beim nächsten Öffnen, ohne neue Anmeldung.
  await changeAdminRole("DELETE", "robin");
  await robin.waitForTimeout(OPENING_PAUSE);
  await robin.reload();
  await robin.getByText("Alles ist auf dem Server").waitFor();
  await robin.getByRole("link", { name: "Personen" }).waitFor({ state: "detached" });
  await changeAdminRole("POST", "robin");
  await robin.waitForTimeout(OPENING_PAUSE);
  await robin.reload();
  await robin.getByRole("link", { name: "Personen" }).waitFor();

  const alex = await (await anotherBrowser()).open();
  await alex.getByRole("link", { name: "Mit dem Konto deines Teams anmelden" }).click();
  await signInAtKeycloak(alex, "alex", "alex-test-passwort");
  await alex.getByText("nicht freigeschaltet").waitFor();

  await button(page, "Abschalten").click();
  await dialog(page).getByRole("button", { name: "Abschalten" }).click();
  await badge(page, "Gespeichert").waitFor();
  await robin.evaluate(() => dispatchEvent(new Event("online")));
  await button(robin, "Neu anmelden").click();
  await heading(robin, "Anmelden").waitFor();
  assert.equal(await robin.getByRole("link", { name: "Mit dem Konto deines Teams anmelden" }).count(), 0);
}, { serve: () => serveApp({ listen: LISTEN }) });
