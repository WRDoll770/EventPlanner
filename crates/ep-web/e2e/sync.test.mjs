// Klicktests für den Abgleich mit dem echten Server.
import assert from "node:assert/strict";

import { button, createAccount, createProject, createStock, grant, heading, nav, scenario, serveApp, setUp, signIn, signOut, openHint } from "./browser.mjs";

const allSent = (page) => page.getByText("Alles ist auf dem Server").waitFor();

/** Alle gespeicherten Änderungen dieses Browsers, dazu kommen vorher `added`. */
const storedChanges = (page, added = []) => page.evaluate(async (added) => {
  const name = `event-planner-${localStorage.getItem("account-id")}`;
  const request = (work) => new Promise((resolve, reject) => {
    work.onsuccess = () => resolve(work.result);
    work.onerror = reject;
  });
  const database = await request(indexedDB.open(name));
  const store = database.transaction("changes", "readwrite").objectStore("changes");
  for (const change of added) await request(store.add(JSON.stringify(change)));
  const changes = await request(store.getAll());
  database.close();
  return changes.map((text) => JSON.parse(text));
}, added);

/** Der Browser erreicht den Server, der Abgleich kommt aber nie zustande. */
const blockSync = (page) => page.routeWebSocket(/api\/sync/, () => {});

scenario("Zwei Browser sehen dieselben Einträge, Neues sofort und Verpasstes danach", async ({ open, server, anotherBrowser }) => {
  const page = await open();
  await setUp(page, server);
  await createProject(page, { name: "Stadtfest" });
  await allSent(page);

  const other = await (await anotherBrowser()).open();
  await signIn(other, "Kim");
  await other.getByRole("link", { name: /Stadtfest/ }).waitFor();
  await other.getByText("Abgleich fertig.").waitFor();

  // Ohne Neuladen in beide Richtungen.
  await createStock(other, { title: "Movinghead", quantity: 4 });
  await nav(page, "Material");
  await page.getByText("Movinghead").first().waitFor();
  await nav(page, "Projekte");
  await createProject(page, { name: "Hafenkonzert" });
  await nav(other, "Projekte");
  await other.getByRole("link", { name: /Hafenkonzert/ }).waitFor();

  // Während der Server aus ist, arbeiten beide weiter.
  await server.halt();
  await page.getByText("Offline").waitFor();
  await nav(page, "Projekte");
  await createProject(page, { name: "Sommerbühne" });
  await nav(other, "Projekte");
  await createProject(other, { name: "Wintermarkt" });
  await page.getByText("wartet auf den Server").waitFor();
  await server.restart();
  for (const browser of [page, other]) {
    await browser.evaluate(() => dispatchEvent(new Event("online")));
    // Vorher ist noch die Bestätigung für das Projekt zu sehen.
    await browser.getByText("Abgleich fertig.").waitFor({ timeout: 20_000 });
    await allSent(browser);
    await nav(browser, "Projekte");
    for (const name of [/Sommerbühne/, /Wintermarkt/, /Hafenkonzert/, /Stadtfest/]) {
      await browser.getByRole("link", { name }).waitFor();
    }
  }
  // Nichts kam doppelt an.
  assert.equal(await other.getByRole("link", { name: /Stadtfest/ }).count(), 1);
}, { serve: serveApp });

scenario("Zwei Tabs gleichen gemeinsam ab, auch nach dem Neuladen", async ({ open, server }) => {
  const page = await open();
  await setUp(page, server);
  const second = await open();
  await createProject(page, { name: "Stadtfest" });
  await createProject(second, { name: "Hafenkonzert" });
  await allSent(page);
  await allSent(second);
  await page.reload();
  await allSent(page);
  const rows = await page.evaluate(async () => {
    const name = `event-planner-${localStorage.getItem("account-id")}`;
    const request = (work) => new Promise((resolve, reject) => {
      work.onsuccess = () => resolve(work.result);
      work.onerror = reject;
    });
    const database = await request(indexedDB.open(name));
    const changes = await request(database.transaction("changes").objectStore("changes").getAll());
    database.close();
    return changes.map((text) => JSON.parse(text)).map(({ id, confirmed }) => ({ id, confirmed }));
  });
  assert.ok(rows.length > 0 && rows.every((row) => row.confirmed));
  assert.equal(new Set(rows.map((row) => row.id)).size, rows.length);
}, { serve: serveApp });

scenario("Abgelehntes bleibt mit Grund stehen, bis man es löscht", async ({ open, server, anotherBrowser }) => {
  const page = await open();
  await setUp(page, server);
  await createProject(page, { name: "Stadtfest" });
  await createAccount(page, "Alex");
  await allSent(page);

  // Alex verliert das Recht zu schreiben, und die Seite weiß noch nichts davon.
  await grant(page, "Alex", "edit_projects");
  const alex = await (await anotherBrowser()).open();
  await signIn(alex, "Alex");
  await alex.getByRole("link", { name: /Stadtfest/ }).waitFor();
  await grant(page, "Alex", "edit_projects", false);
  await createProject(alex, { name: "Privatparty" });
  const refused = await openHint(alex, "Abgelehnte Änderungen");
  await refused.getByText("Dafür fehlt das Recht „Projekte schreiben“.").waitFor();
  await refused.getByText("Name: Privatparty").waitFor();
  await alex.reload();
  await openHint(alex, "Abgelehnte Änderungen");
  await refused.getByText("Privatparty", { exact: true }).waitFor();
  await nav(alex, "Projekte");
  await alex.getByRole("link", { name: /Stadtfest/ }).waitFor();
  assert.equal(await alex.getByRole("link", { name: /Privatparty/ }).count(), 0);
  await nav(page, "Projekte");
  assert.equal(await page.getByRole("link", { name: /Privatparty/ }).count(), 0);

  await refused.getByRole("button", { name: "Löschen: Privatparty" }).click();
  await refused.waitFor({ state: "detached" });
  await alex.reload();
  await alex.getByRole("link", { name: /Stadtfest/ }).waitFor();
  assert.equal(await refused.count(), 0);
}, { serve: serveApp });

scenario("Namen anderer Personen stehen im Verlauf, auch neue und ohne Netz", async ({ open, context, server, anotherBrowser }) => {
  const page = await open();
  await setUp(page, server);
  await nav(page, "Wiki");
  await button(page, "Neue Seite").click();
  await page.getByLabel("Titel", { exact: true }).fill("Hazer");
  await button(page, "Anlegen").click();
  await page.getByRole("main").getByRole("link", { name: "Verlauf" }).click();
  await page.getByRole("listitem").getByText(/^Du, /).waitFor();
  await allSent(page);

  // Alex gab es noch nicht, als Kim sich verbunden hat, und auch nicht bei der
  // Nachfrage drei Sekunden danach. Die nächste käme erst nach 30 Sekunden.
  await page.waitForTimeout(4000);
  await createAccount(page, "Alex");
  await grant(page, "Alex", "edit_wiki");
  const alex = await (await anotherBrowser()).open();
  await signIn(alex, "Alex");
  await nav(alex, "Wiki");
  await alex.getByRole("link", { name: /^Hazer/ }).click();
  await button(alex, "Bearbeiten").click();
  await alex.getByLabel("Text", { exact: true }).fill("Erst lüften");
  await button(alex, "Speichern").click();
  await alex.getByRole("dialog").waitFor({ state: "detached" });
  await alex.getByRole("main").getByRole("link", { name: "Verlauf" }).click();
  await alex.getByRole("listitem").getByText(/^Kim, /).waitFor();
  await alex.getByRole("listitem").getByText(/^Du, /).waitFor();

  // Ohne Neuladen: Mit dem ersten Eintrag holt die Seite auch den Namen.
  await page.getByRole("listitem").getByText(/, gilt jetzt$/).nth(1).waitFor();
  await page.getByRole("listitem").getByText(/^Alex, /).waitFor();
  assert.equal(await page.getByText("Unbekannte Person").count(), 0);

  await page.evaluate(() => navigator.serviceWorker.ready);
  await context.setOffline(true);
  await page.reload();
  await page.getByRole("listitem").getByText(/^Alex, /).waitFor();
}, { serve: serveApp });

scenario("Kennt der Server einen Namen nicht, fragt die Seite nur einmal danach", async ({ open, server, anotherBrowser }) => {
  const page = await open();
  await setUp(page, server);
  let requests = 0;
  await page.route(/api\/people$/, async (route) => {
    requests += 1;
    const answer = await route.fetch();
    const people = await answer.json();
    await route.fulfill({ response: answer, json: people.filter(({ name }) => name !== "Alex") });
  });
  await page.waitForTimeout(4000);
  await createAccount(page, "Alex");
  await grant(page, "Alex", "edit_projects");
  const alex = await (await anotherBrowser()).open();
  await signIn(alex, "Alex");
  requests = 0;
  for (const name of ["Stadtfest", "Herbstball", "Messe"]) {
    await nav(alex, "Projekte");
    await createProject(alex, { name });
    await nav(page, "Projekte");
    await page.getByRole("link", { name: new RegExp(name) }).waitFor();
  }
  assert.equal(requests, 1);
}, { serve: serveApp, serviceWorkers: "block" });

scenario("Gelöschtes nennt die Person, die es gelöscht hat", async ({ open, server, anotherBrowser }) => {
  const page = await open();
  await setUp(page, server);
  await createProject(page, { name: "Stadtfest" });
  await allSent(page);
  await createAccount(page, "Alex");
  await grant(page, "Alex", "edit_projects");

  const alex = await (await anotherBrowser()).open();
  await signIn(alex, "Alex");
  await alex.getByRole("link", { name: /Stadtfest/ }).click();
  await button(alex, "Löschen").click();
  await alex.getByRole("dialog").getByRole("button", { name: "Löschen" }).click();
  await nav(alex, "Gelöschtes");
  await alex.getByText(/^Gelöscht am .* Uhr von dir$/).waitFor();

  await nav(page, "Gelöschtes");
  await page.getByRole("listitem").getByText(/^Gelöscht am .* Uhr/).waitFor();
  await page.evaluate(() => dispatchEvent(new Event("online")));
  await page.getByText(/^Gelöscht am .* Uhr von Alex$/).waitFor();
}, { serve: serveApp });

scenario("Der fertige Abgleich verdrängt keine Bestätigung", async ({ open, server }) => {
  const page = await open();
  await setUp(page, server);
  let release;
  const released = new Promise((resolve) => (release = resolve));
  await page.routeWebSocket(/api\/sync/, async (socket) => {
    await released;
    socket.connectToServer();
  });
  await page.reload();
  await createProject(page, { name: "Stadtfest" });
  const notice = page.locator(".notice");
  await notice.getByText("Projekt angelegt.").waitFor();
  release();
  await allSent(page);
  // So lange braucht der Abgleich höchstens, bis er sich meldet.
  await page.waitForTimeout(1500);
  assert.equal(await notice.innerText(), "Projekt angelegt.");
  await notice.getByText("Abgleich fertig.").waitFor();
}, { serve: serveApp });

scenario("Abmelden warnt vor Ungesendetem, und die nächste Person sieht nichts davon", async ({ open, server }) => {
  const page = await open();
  await setUp(page, server);
  await createAccount(page, "Alex");
  await blockSync(page);
  await page.reload();
  await createProject(page, { name: "Stadtfest" });
  await button(page, "Abmelden").click();
  await page.getByRole("dialog").getByText("noch nicht auf dem Server").waitFor();
  await page.getByRole("dialog").getByRole("button", { name: "Abbrechen" }).click();
  await heading(page, "Stadtfest").waitFor();
  await signOut(page, "Trotzdem abmelden");

  await signIn(page, "Alex");
  await heading(page, "Projekte").waitFor();
  await page.getByText("Alles ist auf dem Server").waitFor();
  assert.equal(await page.getByRole("link", { name: /Stadtfest/ }).count(), 0);
  await page.close();

  // Mit funktionierendem Abgleich kommt es nach dem Anmelden doch noch an.
  const later = await open();
  await signOut(later, "Abmelden");
  await signIn(later, "Kim");
  await later.getByRole("link", { name: /Stadtfest/ }).waitFor();
  await later.getByText("Abgleich fertig.").waitFor();
  await allSent(later);
}, { serve: serveApp });

scenario("Nach dem Einspielen eines Backups bringen die Browser alles zurück", async ({ open, server, context, anotherBrowser }) => {
  const page = await open();
  await setUp(page, server);
  await createAccount(page, "Alex");
  await createProject(page, { name: "Stadtfest" });
  await allSent(page);
  await server.backup();
  await page.evaluate(() => dispatchEvent(new Event("online")));

  // Danach kommt von beiden etwas dazu.
  await nav(page, "Projekte");
  await createProject(page, { name: "Hafenkonzert" });
  await allSent(page);
  await grant(page, "Alex", "edit_projects");
  const alex = await (await anotherBrowser()).open();
  await signIn(alex, "Alex");
  await alex.getByRole("link", { name: /Hafenkonzert/ }).waitFor();
  await createProject(alex, { name: "Sommerbühne" });
  await allSent(alex);
  // Kims Browser ist verloren, und Alex darf laut Backup nichts bearbeiten.
  await context.close();

  await server.restore();
  await alex.reload();
  await button(alex, "Neu anmelden").click();
  await signIn(alex, "Alex");
  await alex.getByText("Abgleich fertig.").waitFor();
  await allSent(alex);

  const kim = await (await anotherBrowser()).open();
  await signIn(kim, "Kim");
  await createProject(kim, { name: "Wintermarkt" });
  await nav(alex, "Projekte");
  await nav(kim, "Projekte");
  for (const browser of [kim, alex]) {
    for (const name of [/Stadtfest/, /Hafenkonzert/, /Sommerbühne/, /Wintermarkt/]) {
      await browser.getByRole("link", { name }).waitFor();
      assert.equal(await browser.getByRole("link", { name }).count(), 1);
    }
    assert.equal(await browser.getByRole("region", { name: "Abgelehnte Änderungen" }).count(), 0);
  }
}, { serve: serveApp });

scenario("Antwortet ein anderer Server, ruht der Abgleich bis zur Zustimmung", async ({ open, server }) => {
  const page = await open();
  await setUp(page, server);
  await createProject(page, { name: "Stadtfest" });
  await allSent(page);
  // Der Browser kennt danach einen anderen Schlüssel, als der Server hat.
  await page.evaluate(() => new Promise((resolve, reject) => {
    const opening = indexedDB.open(`event-planner-${localStorage.getItem("account-id")}`);
    opening.onerror = reject;
    opening.onsuccess = () => {
      const transaction = opening.result.transaction("settings", "readwrite");
      const key = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";
      const server = { key, term: { promotions: 0, revision: 0 } };
      transaction.objectStore("settings").put(JSON.stringify(server), "server");
      transaction.oncomplete = () => { opening.result.close(); resolve(); };
      transaction.onabort = reject;
    };
  }));
  await page.reload();
  await page.getByText("antwortet ein anderer Server als bisher").waitFor();
  await nav(page, "Projekte");
  await createProject(page, { name: "Hafenkonzert" });
  await page.getByText("1 Eintrag wartet auf den Server").waitFor();
  await button(page, "Neuem Server vertrauen").click();
  await allSent(page);
  assert.equal(await page.getByText("antwortet ein anderer Server").count(), 0);
}, { serve: serveApp });

// Seiten für Dateien gibt es noch nicht. Die Änderung kommt deshalb direkt in
// die Datenbank des Browsers, so wie sie später eine Seite schreibt.
scenario("Dateinamen bekommt nur, wer Zugriff auf die Datei hat", async ({ open, server, anotherBrowser }) => {
  const page = await open();
  await setUp(page, server);
  await createProject(page, { name: "Stadtfest" });
  await createAccount(page, "Alex");
  await allSent(page);
  const example = (await storedChanges(page)).find((change) => change.action.set?.value.text === "Stadtfest");
  const { receipt, may_resolve, written_at, ...change } = example;
  const file = "f".repeat(32);
  await storedChanges(page, [{
    ...change,
    id: "e".repeat(32),
    object: file,
    action: { set: { field: "file.name", value: { text: "Geheim.pdf" } } },
    seen: [],
    signature: null,
    confirmed: false,
  }]);
  await page.reload();
  await allSent(page);
  const names = async (browser) => (await storedChanges(browser))
    .filter((change) => change.object === file)
    .map((change) => change.action.set.value.text);
  const waitForNames = async (browser, expected) => {
    for (let tries = 0; JSON.stringify(await names(browser)) !== JSON.stringify(expected); tries += 1) {
      assert.ok(tries < 100, `erwartet: ${expected}`);
      await browser.waitForTimeout(100);
    }
  };
  await waitForNames(page, ["Geheim.pdf"]);

  const alex = await (await anotherBrowser()).open();
  await signIn(alex, "Alex");
  await alex.getByRole("link", { name: /Stadtfest/ }).waitFor();
  await allSent(alex);
  assert.deepEqual(await names(alex), []);

  const account = await alex.evaluate(() => localStorage.getItem("account-id"));
  const share = async (enabled) => {
    const status = await page.evaluate(async (body) => {
      const headers = { "content-type": "application/json" };
      const answer = await fetch("/api/files/shares", { method: "PUT", headers, body: JSON.stringify(body) });
      return answer.status;
    }, { project: change.project, entry: file, account, enabled });
    assert.equal(status, 204);
  };
  // Ohne Neuladen kommt die Datei mit der Freigabe und geht mit ihr.
  await share(true);
  await waitForNames(alex, ["Geheim.pdf"]);
  await share(false);
  await waitForNames(alex, []);
  // Das gilt auch, wenn der Browser dabei nicht verbunden war.
  await alex.goto("about:blank");
  await share(true);
  await alex.goBack();
  await waitForNames(alex, ["Geheim.pdf"]);
  // Neues zu anderen Dingen kommt weiter an.
  await nav(page, "Projekte");
  await createProject(page, { name: "Hafenkonzert" });
  await nav(alex, "Projekte");
  await alex.getByRole("link", { name: /Hafenkonzert/ }).waitFor();
}, { serve: serveApp });
