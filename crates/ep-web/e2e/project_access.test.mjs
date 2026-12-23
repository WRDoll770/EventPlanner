// Klicktests für Owner, Rollen und Rechte in einem einzelnen Projekt mit dem echten Server.
import assert from "node:assert/strict";

import { assertFitsPhone, button, createAccount, createProject, heading, nav, scenario, serveApp, setUp, signIn } from "./browser.mjs";
import { hall } from "./glb.mjs";

const allSent = (page) => page.getByText("Alles ist auf dem Server").waitFor();
const projectLink = (page, name) => page.getByRole("link", { name: new RegExp(name) });

/** Die Zeile einer Person oder Rolle auf der Seite „Zugriff“. */
const row = (page, name) =>
  page.getByRole("listitem").filter({ has: page.getByRole("heading", { level: 3, name, exact: true }) });
const choice = (page, name) => page.getByLabel(`Rechte von ${name}`, { exact: true });

async function openAccess(page, project) {
  await nav(page, "Projekte");
  await projectLink(page, project).click();
  await heading(page, project).waitFor();
  await page.getByRole("link", { name: "Zugriff", exact: true }).click();
  await page.getByRole("heading", { level: 2, name: "Rollen" }).waitFor();
}

async function createRole(page, name, permissions) {
  await button(page, "Neue Rolle").click();
  await page.getByRole("dialog").getByLabel("Name", { exact: true }).fill(name);
  await button(page, "Anlegen").click();
  await page.getByRole("dialog").waitFor({ state: "detached" });
  await page.getByText(`Rechte der Rolle „${name}“`).click();
  for (const permission of permissions) await turn(row(page, name), permission, true);
}

/** Schaltet ein Recht und wartet, bis der Server es bestätigt hat. */
async function turn(where, permission, enabled) {
  await where.getByRole("checkbox", { name: permission }).setChecked(enabled);
  await where.locator('input[aria-busy="true"]').first().waitFor({ state: "detached" });
}

/** Kim ist Admin und hat „Stadtfest“ und „Hafenkonzert“ angelegt. */
async function start({ open, server, anotherBrowser }, accounts) {
  const kim = await open();
  await setUp(kim, server);
  for (const name of ["Stadtfest", "Hafenkonzert"]) {
    await createProject(kim, { name });
    await nav(kim, "Projekte");
  }
  await allSent(kim);
  const pages = { kim };
  for (const [name, permissions] of accounts) {
    await createAccount(kim, name, permissions);
    const page = await (await anotherBrowser()).open();
    await signIn(page, name);
    await allSent(page);
    pages[name.toLowerCase()] = page;
  }
  return pages;
}

scenario("Ein Owner vergibt ohne Adminrechte eine Rolle mit und ohne einzelne Rechte", async (tools) => {
  const { kim, alex, robin } = await start(tools, [["Alex", []], ["Robin", []]]);
  assert.equal(await projectLink(alex, "Stadtfest").count(), 0);

  // Ein Admin ernennt Alex zum Owner, nur in diesem Projekt.
  await openAccess(kim, "Stadtfest");
  await kim.getByLabel("Owner: Alex", { exact: true }).check();
  await row(kim, "Alex").getByText("Darf hier alles und vergibt die Rechte").waitFor();
  await projectLink(alex, "Stadtfest").waitFor();
  assert.equal(await projectLink(alex, "Hafenkonzert").count(), 0);

  await alex.reload();
  await openAccess(alex, "Stadtfest");
  assert.equal(await alex.getByRole("checkbox", { name: /^Owner/ }).count(), 0, "Owner ernennt nur ein Admin");
  await createRole(alex, "Licht", ["Projekte lesen", "Projekt-Chat lesen"]);
  await row(alex, "Licht").getByText("Darf hier: Projekte lesen, Projekt-Chat lesen").waitFor();

  // Die Rolle gilt sofort, und nur hier.
  await choice(alex, "Robin").selectOption("Rolle: Licht");
  await projectLink(robin, "Stadtfest").waitFor();
  assert.equal(await projectLink(robin, "Hafenkonzert").count(), 0);

  // Mit einem Recht mehr und einem weniger als in der Rolle.
  await alex.getByText("Einzelne Rechte von Robin").click();
  await turn(row(alex, "Robin"), "Projekte schreiben", true);
  await turn(row(alex, "Robin"), "Projekt-Chat lesen", false);
  await row(alex, "Robin").getByText("Darf hier: Projekte lesen, Projekte schreiben").waitFor();
  assert.equal(await row(alex, "Robin").getByText("abweichend").count(), 2);

  await robin.reload();
  await projectLink(robin, "Stadtfest").click();
  await button(robin, "Bearbeiten").waitFor();
  assert.equal(await robin.getByRole("link", { name: "Zugriff", exact: true }).count(), 0);

  // Ändert sich die Rolle, bleiben die Abweichungen.
  await turn(row(alex, "Licht"), "Projekte lesen", false);
  await row(alex, "Robin").getByText("Darf hier: Projekte schreiben").waitFor();
  await nav(robin, "Projekte");
  await projectLink(robin, "Stadtfest").waitFor({ state: "detached" });
}, { serve: serveApp });

scenario("Ein Owner ohne allgemeine Rechte gibt dem Projekt ein 3D-Modell für alle", async (tools) => {
  const { kim, alex } = await start(tools, [["Alex", []]]);
  await openAccess(kim, "Stadtfest");
  await kim.getByLabel("Owner: Alex", { exact: true }).check();
  await projectLink(alex, "Stadtfest").click();
  await alex.getByRole("link", { name: "3D", exact: true }).click();
  await alex.getByLabel("Modell wählen", { exact: true })
    .setInputFiles({ name: "halle.glb", mimeType: "model/gltf-binary", buffer: hall() });
  await alex.getByText("Alle im Projekt sehen dieses Modell.").waitFor();
  await kim.getByRole("link", { name: "3D", exact: true }).click();
  await kim.getByRole("heading", { level: 2, name: "halle.glb", exact: true }).waitFor();
}, { serve: serveApp });

scenario("Einzelne Rechte ersetzen in einem Projekt die allgemeinen", async (tools) => {
  const { kim, alex } = await start(tools, [["Alex", ["read_projects", "edit_projects"]]]);
  await projectLink(alex, "Hafenkonzert").waitFor();
  await openAccess(kim, "Hafenkonzert");
  await kim.getByText("Einzelne Rechte von Alex").click();
  await turn(row(kim, "Alex"), "Projekte lesen", false);
  await row(kim, "Alex").getByText("Darf hier: Projekte schreiben").waitFor();
  await projectLink(alex, "Hafenkonzert").waitFor({ state: "detached" });
  await projectLink(alex, "Stadtfest").waitFor();

  await choice(kim, "Alex").selectOption("Allgemeine Rechte");
  await projectLink(alex, "Hafenkonzert").waitFor();
}, { serve: serveApp });

scenario("Für Dateien im Chat zählt das Recht im Projekt, in Direktnachrichten das allgemeine", async (tools) => {
  const { kim, alex } = await start(tools, [["Alex", ["read_projects", "read_chat", "read_direct", "download_files"]]]);
  await openAccess(kim, "Stadtfest");
  await kim.getByText("Einzelne Rechte von Alex").click();
  await turn(row(kim, "Alex"), "Dateien herunterladen", false);

  const send = async (name) => {
    await kim.locator("input[type=file]:not([accept])")
      .setInputFiles({ name, mimeType: "text/plain", buffer: Buffer.from("Tor 3") });
    await button(kim, "Senden").click();
    await button(kim, `Ansehen: ${name}`).waitFor();
  };
  await kim.getByRole("navigation", { name: "Bereiche des Projekts" }).getByRole("link", { name: "Chat" }).click();
  await send("Projekt.txt");
  await nav(kim, /^Chat/);
  await kim.getByLabel("Neue Direktnachricht an").selectOption({ label: "Alex" });
  await send("Direkt.txt");

  const dialog = alex.getByRole("dialog", { name: "Datei ansehen" });
  const missing = dialog.getByText("Zum Herunterladen fehlt dir das Recht „Dateien herunterladen“.");
  await projectLink(alex, "Stadtfest").click();
  await alex.getByRole("navigation", { name: "Bereiche des Projekts" }).getByRole("link", { name: "Chat" }).click();
  await button(alex, "Ansehen: Projekt.txt").click();
  await dialog.getByText("Tor 3").waitFor();
  await missing.waitFor();
  assert.equal(await dialog.getByRole("link").count(), 0);
  await button(dialog, "Schließen").click();

  await nav(alex, /^Chat/);
  await alex.getByRole("main").getByRole("link", { name: /^Kim/ }).click();
  await button(alex, "Ansehen: Direkt.txt").click();
  await dialog.getByText("Tor 3").waitFor();
  await dialog.getByRole("link", { name: "Herunterladen: Direkt.txt" }).waitFor();
  assert.equal(await missing.count(), 0);
}, { serve: serveApp });

scenario("Wer ein Projekt anlegt, ist dort Owner", async (tools) => {
  const { alex } = await start(tools, [["Alex", ["read_projects", "edit_projects"]]]);
  await projectLink(alex, "Stadtfest").click();
  await heading(alex, "Stadtfest").waitFor();
  assert.equal(await alex.getByRole("link", { name: "Zugriff", exact: true }).count(), 0);

  await nav(alex, "Projekte");
  await createProject(alex, { name: "Sommernacht" });
  await alex.getByRole("link", { name: "Zugriff", exact: true }).click();
  await row(alex, "Alex (du)").getByText("Darf hier alles und vergibt die Rechte").waitFor();
}, { serve: serveApp });

scenario("Eine Rolle lässt sich umbenennen, aber erst löschen, wenn niemand sie hat", async (tools) => {
  const { kim } = await start(tools, [["Alex", []]]);
  await openAccess(kim, "Stadtfest");
  await createRole(kim, "Helfer", ["Projekte lesen"]);
  await button(kim, "Umbenennen: Helfer").click();
  await kim.getByRole("dialog").getByLabel("Name", { exact: true }).fill("Aufbau");
  await kim.getByRole("dialog").getByRole("button", { name: "Umbenennen" }).click();
  await kim.getByRole("dialog").waitFor({ state: "detached" });
  await choice(kim, "Alex").selectOption("Rolle: Aufbau");
  await row(kim, "Aufbau").getByText("Hat eine Person").waitFor();

  await button(kim, "Löschen: Aufbau").click();
  await kim.getByRole("dialog").getByRole("button", { name: "Löschen" }).click();
  await kim.getByText("Gib den Personen zuerst eine andere Rolle oder einzelne Rechte.").waitFor();
  await button(kim, "Abbrechen").click();

  // Ohne Rolle darf die Person weiter genau dasselbe.
  await choice(kim, "Alex").selectOption("Einzelne Rechte");
  await row(kim, "Aufbau").getByText("Hat noch niemand").waitFor();
  await row(kim, "Alex").getByText("Darf hier: Projekte lesen").waitFor();
  await button(kim, "Löschen: Aufbau").click();
  await kim.getByRole("dialog").getByRole("button", { name: "Löschen" }).click();
  await kim.getByText("Noch keine Rolle.").waitFor();
}, { serve: serveApp });

scenario("Die Seite „Zugriff“ passt aufs Handy", async (tools) => {
  const { kim } = await start(tools, [["Alex", []]]);
  await openAccess(kim, "Stadtfest");
  await createRole(kim, "Licht und Bühnentechnik", ["Projekte lesen"]);
  await choice(kim, "Alex").selectOption("Rolle: Licht und Bühnentechnik");
  await kim.getByText("Einzelne Rechte von Alex").click();
  await turn(row(kim, "Alex"), "Dateien herunterladen", true);
  await assertFitsPhone(kim);
}, { serve: serveApp, viewport: { width: 360, height: 740 } });
