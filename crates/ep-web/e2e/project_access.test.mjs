// Klicktests für Owner, Rollen und Rechte in einem einzelnen Projekt mit dem echten Server.
import assert from "node:assert/strict";

import {
  assertFitsPhone, button, createAccount, createProject, createStock, heading, nav, openProject, plan, scenario, serveApp, setUp,
  signIn,
} from "./browser.mjs";
import { hall } from "./glb.mjs";

const allSent = (page) => page.getByText("Alles ist auf dem Server").waitFor();
const projectLink = (page, name) => page.getByRole("link", { name: new RegExp(name) });

/** Die Zeile einer Person oder Rolle auf der Seite „Zugriff“. */
const row = (page, name) =>
  page.getByRole("listitem").filter({ has: page.getByRole("heading", { level: 3, name, exact: true }) });
const choice = (page, name) => page.getByLabel(`Rolle von ${name}`, { exact: true });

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
  // Speichert die Seite noch etwas anderes, übergeht sie den Klick.
  await where.locator('input[aria-busy="true"]').first().waitFor({ state: "detached" });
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
  await choice(alex, "Robin").selectOption("Licht");
  await projectLink(robin, "Stadtfest").waitFor();
  assert.equal(await projectLink(robin, "Hafenkonzert").count(), 0);

  // Mit einem Recht mehr und einem weniger als in der Rolle.
  await alex.getByText("Einzelne Rechte von Robin").click();
  await turn(row(alex, "Robin"), "Projekte schreiben", true);
  await turn(row(alex, "Robin"), "Projekt-Chat lesen", false);
  await row(alex, "Robin").getByText("Darf hier: Projekte lesen, Projekte schreiben").waitFor();
  assert.equal(await row(alex, "Robin").getByText("hier erlaubt").count(), 1);
  assert.equal(await row(alex, "Robin").locator(".differs", { hasText: "hier verboten" }).count(), 1);

  await robin.reload();
  await projectLink(robin, "Stadtfest").click();
  await button(robin, "Bearbeiten").waitFor();
  assert.equal(await robin.getByRole("link", { name: "Zugriff", exact: true }).count(), 0);

  // Ändert sich die Rolle, bleibt, was einzeln eingestellt ist.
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

scenario("Allgemeine Rechte gelten auch im Projekt, bis sie dort verboten sind", async (tools) => {
  const { kim, alex } = await start(tools, [["Alex", ["read_projects", "edit_projects"]]]);
  await projectLink(alex, "Hafenkonzert").waitFor();
  await openAccess(kim, "Hafenkonzert");
  // Eine Rolle gibt etwas dazu und nimmt nichts weg.
  await createRole(kim, "Presse", ["Projekt-Chat lesen"]);
  await choice(kim, "Alex").selectOption("Presse");
  await row(kim, "Alex").getByText("Darf hier: Projekte lesen, Projekte schreiben, Projekt-Chat lesen").waitFor();

  await kim.getByText("Einzelne Rechte von Alex").click();
  await turn(row(kim, "Alex"), "Projekte lesen", false);
  await row(kim, "Alex").getByRole("checkbox", { name: "Projekte lesen, hier verboten" }).waitFor();
  await row(kim, "Alex").getByText("Darf hier: Projekte schreiben, Projekt-Chat lesen").waitFor();
  await projectLink(alex, "Hafenkonzert").waitFor({ state: "detached" });
  await projectLink(alex, "Stadtfest").waitFor();

  // Wieder erlaubt ist es wie vorher, nichts bleibt eigens eingestellt.
  await turn(row(kim, "Alex"), "Projekte lesen", true);
  await projectLink(alex, "Hafenkonzert").waitFor();
  assert.equal(await row(kim, "Alex").locator(".differs").count(), 0);

  await turn(row(kim, "Alex"), "Projekte lesen", false);
  await projectLink(alex, "Hafenkonzert").waitFor({ state: "detached" });
  await button(kim, "Zurücksetzen: Alex").click();
  await projectLink(alex, "Hafenkonzert").waitFor();
  await button(kim, "Zurücksetzen: Alex").waitFor({ state: "detached" });
  await row(kim, "Presse").getByText("Hat noch niemand").waitFor();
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
  await choice(kim, "Alex").selectOption("Aufbau");
  await row(kim, "Aufbau").getByText("Hat eine Person").waitFor();

  await button(kim, "Löschen: Aufbau").click();
  await kim.getByRole("dialog").getByRole("button", { name: "Löschen" }).click();
  await kim.getByText("Gib den Personen zuerst eine andere Rolle oder keine.").waitFor();
  await button(kim, "Abbrechen").click();

  await choice(kim, "Alex").selectOption("Keine Rolle");
  await row(kim, "Aufbau").getByText("Hat noch niemand").waitFor();
  await row(kim, "Alex").getByText("Darf hier nichts").waitFor();
  await button(kim, "Löschen: Aufbau").click();
  await kim.getByRole("dialog").getByRole("button", { name: "Löschen" }).click();
  await kim.getByText("Noch keine Rolle.").waitFor();
}, { serve: serveApp });

scenario("Die Seite „Zugriff“ passt aufs Handy", async (tools) => {
  const { kim } = await start(tools, [["Alex", []]]);
  await openAccess(kim, "Stadtfest");
  await createRole(kim, "Licht und Bühnentechnik", ["Projekte lesen"]);
  await choice(kim, "Alex").selectOption("Licht und Bühnentechnik");
  await kim.getByText("Einzelne Rechte von Alex").click();
  await turn(row(kim, "Alex"), "Dateien herunterladen", true);
  await kim.getByText("Protokoll: wer wann").click();
  await logLines(kim).getByText("zusätzlich: Dateien herunterladen").waitFor();
  await assertFitsPhone(kim);
}, { serve: serveApp, viewport: { width: 360, height: 740 } });

/** Die Einträge im Protokoll, das Neueste zuerst. */
const logLines = (page) => page.locator(".log li");

scenario("Das Protokoll zeigt Ownern, wer was geändert hat", async (tools) => {
  const { kim, alex, robin } = await start(tools, [["Alex", []], ["Robin", ["read_projects"]]]);
  await openAccess(kim, "Stadtfest");
  await kim.getByLabel("Owner: Alex", { exact: true }).check();
  await row(kim, "Alex").getByText("Darf hier alles und vergibt die Rechte").waitFor();

  await projectLink(alex, "Stadtfest").waitFor();
  await alex.reload();
  await openAccess(alex, "Stadtfest");
  await alex.getByText("Protokoll: wer wann").click();
  await logLines(alex).filter({ hasText: "Kim hat Alex zum Owner gemacht" }).waitFor();
  await logLines(alex).filter({ hasText: "Kim ist jetzt Owner" }).waitFor();

  // Offen bleibt es aktuell.
  await createRole(alex, "Licht", ["Projekte lesen"]);
  await choice(alex, "Robin").selectOption("Licht");
  const given = logLines(alex).filter({ hasText: "Alex hat den Zugriff von Robin geändert" });
  await given.getByText("Vorher: allgemeine Rechte").waitFor();
  await given.getByText("Jetzt: allgemeine Rechte und Rolle „Licht“", { exact: true }).waitFor();
  assert.equal(await logLines(alex).count(), 5);

  // Auch ohne die Rolle steht noch da, wie sie hieß.
  await choice(alex, "Robin").selectOption("Keine Rolle");
  await row(alex, "Licht").getByText("Hat noch niemand").waitFor();
  await button(alex, "Löschen: Licht").click();
  await alex.getByRole("dialog").getByRole("button", { name: "Löschen" }).click();
  const deleted = logLines(alex).first();
  await deleted.getByText("Alex hat die Rolle „Licht“ gelöscht").waitFor();
  await deleted.getByText("Vorher: Projekte lesen").waitFor();
  await logLines(alex).getByText("Vorher: allgemeine Rechte und Rolle „Licht“", { exact: true }).waitFor();

  // Wer kein Owner ist, bekommt es auch am Server vorbei an der Seite nicht.
  const project = new URL(alex.url()).hash.match(/[0-9a-f]{32}/)[0];
  const status = (page) =>
    page.evaluate(async (project) => (await fetch(`api/projects/${project}/access/log`)).status, project);
  assert.equal(await status(alex), 200);
  assert.equal(await status(robin), 403);
}, { serve: serveApp });

scenario("Älteres im Protokoll lädt auf Wunsch nach", async (tools) => {
  const { kim } = await start(tools, [["Alex", []]]);
  await openAccess(kim, "Stadtfest");
  const project = new URL(kim.url()).hash.match(/[0-9a-f]{32}/)[0];
  await kim.evaluate(async (project) => {
    const accounts = await (await fetch("api/accounts")).json();
    const alex = accounts.find((account) => account.name === "Alex").id;
    for (let number = 0; number < 100; number += 1) {
      const answer = await fetch(`api/projects/${project}/access/people/${alex}/permission`, {
        method: "PUT",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ permission: "read_chat", enabled: number % 2 === 0 }),
      });
      if (!answer.ok) throw new Error(`${answer.status}`);
    }
  }, project);
  await kim.getByText("Protokoll: wer wann").click();
  await logLines(kim).nth(99).waitFor();
  assert.equal(await logLines(kim).count(), 100);
  await button(kim, "Ältere anzeigen").click();
  await logLines(kim).filter({ hasText: "Kim ist jetzt Owner" }).waitFor();
  assert.equal(await logLines(kim).count(), 101);
  assert.equal(await button(kim, "Ältere anzeigen").count(), 0);
}, { serve: serveApp });

scenario("Material aus einem verborgenen Projekt zählt mit, ohne dass man erfährt, wofür", async (tools) => {
  const { kim, alex } = await start(tools, [["Alex", ["read_projects", "edit_projects", "read_material"]]]);
  await createStock(kim, { title: "LED Spot", quantity: 10 });
  await openProject(kim, "Hafenkonzert");
  await plan(kim, "LED Spot", 8);
  await openAccess(kim, "Hafenkonzert");
  await kim.getByText("Einzelne Rechte von Alex").click();
  await turn(row(kim, "Alex"), "Projekte lesen", false);
  await projectLink(alex, "Hafenkonzert").waitFor({ state: "detached" });

  // Beim Einplanen steht da, warum nur noch zwei frei sind.
  await openProject(alex, "Stadtfest");
  await button(alex, "Material einplanen").click();
  const dialog = alex.getByRole("dialog");
  await dialog.getByText("2 frei", { exact: true }).waitFor();
  await dialog.getByText("8 für ein anderes Projekt eingeplant, das du nicht sehen darfst", { exact: true }).waitFor();
  await dialog.getByLabel("LED Spot").fill("5");
  await dialog.getByText("Damit 3 zu wenig, auch gebraucht für ein anderes Projekt, das du nicht sehen darfst").waitFor();
  await assertFitsPhone(alex);
  await button(alex, "Einplanen").click();
  // Im Dialog steht fast derselbe Text. Gespeichert ist erst, wenn er zu ist.
  await dialog.waitFor({ state: "detached" });
  const shortage = alex.getByText("3 zu wenig, auch gebraucht für ein anderes Projekt, das du nicht sehen darfst");
  await shortage.waitFor();
  await assertFitsPhone(alex);
  await allSent(alex);

  // Ohne Server bleibt der letzte Stand.
  await alex.evaluate(() => navigator.serviceWorker.ready);
  await alex.context().setOffline(true);
  await alex.reload();
  await shortage.waitFor();
  await nav(alex, "Material");
  await alex.getByText(/^Überbucht: 3 zu wenig für /).waitFor();
  await alex.getByRole("link", { name: /LED Spot/ }).click();
  await alex.getByText("Anderes Projekt, das du nicht sehen darfst", { exact: true }).waitFor();
  await assertFitsPhone(alex);
  assert.equal(await alex.getByText("Hafenkonzert").count(), 0);
  await alex.context().setOffline(false);

  // Kim sieht dieselbe Zahl und den Namen, und mit dem Recht auch Alex.
  await openProject(kim, "Stadtfest");
  await kim.getByText("3 zu wenig, auch gebraucht für Hafenkonzert").waitFor();
  await openAccess(kim, "Hafenkonzert");
  await kim.getByText("Einzelne Rechte von Alex").click();
  await turn(row(kim, "Alex"), "Projekte lesen", true);
  await alex.getByRole("link", { name: /Hafenkonzert/ }).waitFor();
  await alex.getByText("Anderes Projekt, das du nicht sehen darfst", { exact: true }).waitFor({ state: "detached" });
  await openProject(alex, "Stadtfest");
  await alex.getByText("3 zu wenig, auch gebraucht für Hafenkonzert").waitFor();
}, { serve: serveApp });
