// Klicktests für Ersteinrichtung, Anmelden und Abmelden mit dem echten Server.
import assert from "node:assert/strict";

import { assertFitsPhone, button, createProject, heading, scenario, serveApp } from "./browser.mjs";

const PASSWORD = "nur-fuer-diesen-test";

/** Legt den Admin Kim über die Seite an. Danach ist Kim angemeldet. */
async function setUp(page, server) {
  await heading(page, "Server einrichten").waitFor();
  await page.getByLabel("Einmalcode").fill(server.code);
  await page.getByLabel("Name").fill("Kim");
  await page.getByLabel("Passwort, mindestens 12 Zeichen").fill(PASSWORD);
  await page.getByLabel("Passwort wiederholen").fill(PASSWORD);
  await button(page, "Einrichten").click();
  await heading(page, "Projekte").waitFor();
}

async function signIn(page, name, password = PASSWORD) {
  await heading(page, "Anmelden").waitFor();
  await page.getByLabel("Name").fill(name);
  await page.getByLabel("Passwort").fill(password);
  await button(page, "Anmelden").click();
}

const signOut = async (page, confirm) => {
  await button(page, "Abmelden").click();
  await page.getByRole("dialog").getByRole("button", { name: confirm }).click();
  await heading(page, "Anmelden").waitFor();
};

/** Legt über die Schnittstelle ein weiteres Konto an, eine Seite dafür fehlt noch. */
const createAccount = (page, name) =>
  page.evaluate(
    async ([name, password]) => {
      const headers = { "content-type": "application/json" };
      const answer = await fetch("api/accounts", { method: "POST", headers, body: JSON.stringify({ name, password }) });
      if (!answer.ok) throw new Error(`Status ${answer.status}`);
    },
    [name, PASSWORD],
  );

scenario("Der Server lässt sich im Browser einrichten, Fehler werden erklärt", async ({ open, server }) => {
  const page = await open();
  await heading(page, "Server einrichten").waitFor();
  await assertFitsPhone(page);
  await page.getByLabel("Einmalcode").fill("falsch");
  await page.getByLabel("Name").fill("Kim");
  await page.getByLabel("Passwort, mindestens 12 Zeichen").fill(PASSWORD);
  await page.getByLabel("Passwort wiederholen").fill("anders");
  await button(page, "Einrichten").click();
  await page.getByText("Die Passwörter sind verschieden.").waitFor();
  await page.getByLabel("Passwort wiederholen").fill(PASSWORD);
  await button(page, "Einrichten").click();
  await page.getByText("Der Einmalcode stimmt nicht.").waitFor();

  await setUp(page, server);
  await page.getByText("Verbunden").waitFor();
  await assertFitsPhone(page);
  // Der Autor der Änderungen ist das Konto, nicht mehr eine erfundene Person.
  await createProject(page, { name: "Stadtfest" });
  const authorIsAccount = await page.evaluate(async () => {
    const { id } = await (await fetch("api/session")).json();
    const names = (await indexedDB.databases()).map((database) => database.name);
    return names.includes(`event-planner-${id}`) && localStorage.getItem("account-id") === id;
  });
  assert.equal(authorIsAccount, true);
}, { serve: serveApp, viewport: { width: 390, height: 844 } });

scenario("Abmelden warnt, und die nächste Person sieht keine fremden Einträge", async ({ open, server }) => {
  const page = await open();
  await setUp(page, server);
  await createAccount(page, "Alex");
  await createProject(page, { name: "Stadtfest" });
  const second = await open();
  await second.getByRole("link", { name: /Stadtfest/ }).waitFor();

  await button(page, "Abmelden").click();
  await page.getByRole("dialog").getByText("noch nicht auf dem Server").waitFor();
  await page.getByRole("dialog").getByRole("button", { name: "Abbrechen" }).click();
  await heading(page, "Stadtfest").waitFor();
  await signOut(page, "Trotzdem abmelden");
  // Auch der zweite Tab zeigt nichts mehr.
  await heading(second, "Anmelden").waitFor();

  await signIn(page, "Alex", "falsches-passwort");
  await page.getByRole("alert").getByText("falsch").waitFor();
  await signIn(page, "Alex");
  await heading(page, "Projekte").waitFor();
  await page.getByText("Nichts wartet auf den Server").waitFor();
  assert.equal(await page.getByRole("link", { name: /Stadtfest/ }).count(), 0);

  await signOut(page, "Abmelden");
  await signIn(page, "Kim");
  await page.getByRole("link", { name: /Stadtfest/ }).waitFor();
}, { serve: serveApp });

scenario("Ohne Verbindung geht die Arbeit weiter, auch nach dem Neuladen", async ({ open, server }) => {
  const page = await open();
  await setUp(page, server);
  await page.evaluate(() => navigator.serviceWorker.ready);
  await page.waitForFunction(async () => (await caches.match("./")) !== undefined);

  await server.halt();
  await page.reload();
  await heading(page, "Projekte").waitFor();
  await page.getByText("Offline").waitFor();
  await createProject(page, { name: "Stadtfest" });
  // Abmelden braucht den Server. Die Seite sagt es, statt nur so zu tun.
  await button(page, "Abmelden").click();
  await button(page, "Trotzdem abmelden").click();
  await page.getByText("Du bist noch angemeldet.").waitFor();
  await button(page, "Abbrechen").click();

  await server.restart();
  await page.evaluate(() => dispatchEvent(new Event("online")));
  await page.getByText("Verbunden").waitFor();
  await heading(page, "Stadtfest").waitFor();
}, { serve: serveApp });

scenario("Eine abgelaufene Anmeldung unterbricht die Arbeit nicht", async ({ open, server, context }) => {
  const page = await open();
  await setUp(page, server);
  await createProject(page, { name: "Stadtfest" });
  await context.clearCookies();
  await page.reload();
  await page.getByText("Du bist nicht mehr angemeldet.").waitFor();
  await heading(page, "Stadtfest").waitFor();
  await button(page, "Neu anmelden").click();
  await signIn(page, "Kim");
  await heading(page, "Stadtfest").waitFor();
  assert.equal(await page.getByText("Du bist nicht mehr angemeldet.").count(), 0);
}, { serve: serveApp });

scenario("Ohne Server und ohne Anmeldung erklärt die Seite, was fehlt", async ({ open, server }) => {
  const page = await open();
  await setUp(page, server);
  await page.evaluate(() => navigator.serviceWorker.ready);
  await page.waitForFunction(async () => (await caches.match("./")) !== undefined);
  await signOut(page, "Abmelden");
  await server.halt();
  await page.reload();
  await heading(page, "Der Server ist nicht erreichbar").waitFor();
  await server.restart();
  await button(page, "Noch einmal versuchen").click();
  await heading(page, "Anmelden").waitFor();
}, { serve: serveApp });
