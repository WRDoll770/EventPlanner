// Klicktests für Ersteinrichtung, Anmelden und Abmelden mit dem echten Server.
import assert from "node:assert/strict";

import { OTHER_HOST, PASSWORD, assertFitsPhone, button, createAccount, createProject, heading, scenario, serveApp, setUp, signIn, signOut } from "./browser.mjs";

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

scenario("Ohne HTTPS erklärt die Seite, warum es nicht weitergeht, bevor jemand etwas eingibt", async ({ open, context, server }) => {
  const other = await context.newPage();
  const address = new URL(server.url);
  address.hostname = OTHER_HOST;
  const explains = async (title) => {
    await other.goto(address.href);
    await heading(other, title).waitFor();
    await other.getByText("Diese Seite ist ohne HTTPS geöffnet").waitFor();
    assert.equal(await other.getByRole("textbox").count(), 0);
    assert.equal(await other.getByRole("button").count(), 0);
    await assertFitsPhone(other);
  };
  await explains("Server einrichten");

  // Auf dem eigenen Rechner geht beides wie bisher, auch über den Namen.
  address.hostname = "localhost";
  const page = await context.newPage();
  await page.goto(address.href);
  await setUp(page, server);
  await signOut(page, "Abmelden");
  await signIn(page, "Kim");
  await heading(page, "Projekte").waitFor();

  address.hostname = OTHER_HOST;
  await explains("Anmelden");
  await (await open()).getByLabel("Passwort").waitFor();
}, { serve: serveApp, viewport: { width: 390, height: 844 } });

scenario("Abmelden gilt für alle Tabs, danach kann sich jemand anderes anmelden", async ({ open, server }) => {
  const page = await open();
  await setUp(page, server);
  await createAccount(page, "Alex");
  await createProject(page, { name: "Stadtfest" });
  const second = await open();
  await second.getByRole("link", { name: /Stadtfest/ }).waitFor();

  await page.getByText("Alles ist auf dem Server").waitFor();
  await signOut(page, "Abmelden");
  // Auch der zweite Tab zeigt nichts mehr.
  await heading(second, "Anmelden").waitFor();

  await signIn(page, "Alex", "falsches-passwort");
  await page.getByRole("alert").getByText("falsch").waitFor();
  await signIn(page, "Alex");
  await heading(page, "Projekte").waitFor();
  // Auch andere Personen sehen, was auf dem Server liegt.
  await page.getByRole("link", { name: /Stadtfest/ }).waitFor();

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

for (const [device, viewport] of [["Handy", { width: 360, height: 740 }], ["Computer", { width: 1280, height: 800 }]]) {
  scenario(`Der Hinweis auf die abgelaufene Anmeldung verschiebt die Seite nicht: ${device}`, async ({ open, server, context }) => {
    const page = await open();
    await setUp(page, server);
    await createProject(page, { name: "Stadtfest" });
    await page.getByText("Alles ist auf dem Server").waitFor();
    const title = heading(page, "Stadtfest");
    // Auf dem Handy steht das Menü darüber, und dessen Höhe hängt vom Text zur Verbindung ab.
    const place = async () => {
      const top = await page.getByRole("main").evaluate((main) => main.getBoundingClientRect().top);
      return Math.round((await title.boundingBox()).y - top);
    };
    const before = await place();
    await context.clearCookies();
    await server.halt();
    await server.restart();
    await page.evaluate(() => dispatchEvent(new Event("online")));
    const hint = page.getByRole("alert").filter({ hasText: "Du bist nicht mehr angemeldet." });
    await hint.waitFor();
    assert.equal(await place(), before);
    const { y, height } = await hint.boundingBox();
    assert.ok(y >= 0 && y + height <= viewport.height, "Der Hinweis ist ohne Scrollen zu sehen");
    await assertFitsPhone(page);
    await button(page, "Neu anmelden").click();
    await button(page, "Anmelden").waitFor();
  }, { serve: serveApp, viewport });
}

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
