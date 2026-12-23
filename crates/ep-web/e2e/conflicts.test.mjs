import assert from "node:assert/strict";
import { assertFitsPhone, button, createProject, heading, scenario } from "./browser.mjs";

const PEOPLE = {
  "000000000000000000000000000000a1": "Alex",
  "000000000000000000000000000000b2": "Kim",
  "000000000000000000000000000000c3": "Robin",
};
const idOf = (name) => Object.keys(PEOPLE).find((id) => PEOPLE[id] === name);

/** Führt `work` in der Datenbank der Seite aus und wartet, bis alles gespeichert ist. */
const inDatabase = (page, work, data) => page.evaluate(`(${run})(${JSON.stringify(data ?? null)}, (stores, data, done) => { ${work} })`);
// Als Text, weil die Seite selbst keinen Text als Code ausführen darf.
const run = (data, work) => new Promise((resolve, reject) => {
  const opening = indexedDB.open("event-planner");
  opening.onerror = reject;
  opening.onsuccess = () => {
    const transaction = opening.result.transaction(["changes", "decisions", "settings"], "readwrite");
    let result;
    transaction.oncomplete = () => { opening.result.close(); resolve(result); };
    transaction.onabort = reject;
    work((name) => transaction.objectStore(name), data, (value) => { result = value; });
  };
});

/** Trägt ein, was sonst die Anmeldung einträgt, und lädt neu. */
async function signIn(page, name, mayResolve) {
  await inDatabase(page, `
    stores("settings").put(data.id, "author");
    stores("settings").put(String(data.mayResolve), "may_resolve");
    stores("settings").put(JSON.stringify(data.people), "names");
  `, { id: idOf(name), mayResolve, people: PEOPLE });
  await page.reload();
  await page.locator("h1").waitFor();
}

/**
 * Übernimmt die Rolle des Hauptservers, den conflicts-server.test.mjs wirklich startet:
 * bestätigt alles und verteilt es. Bei zwei Entscheidungen zur selben Frage gilt
 * die aus dem zuerst genannten Browser. `admins` dürfen Konflikte entscheiden.
 */
async function exchange(pages, admins) {
  const changes = new Map();
  const decisions = new Map();
  for (const page of pages) {
    const [ownChanges, ownDecisions] = await inDatabase(page, `
      const all = [];
      stores("changes").getAll().onsuccess = (event) => { all[0] = event.target.result; };
      stores("decisions").getAll().onsuccess = (event) => { all[1] = event.target.result; done(all); };
    `);
    for (const change of ownChanges.map((text) => JSON.parse(text))) {
      const mayResolve = admins.map(idOf).includes(change.author);
      changes.set(change.id, { ...change, confirmed: true, ...(mayResolve && { may_resolve: true }) });
    }
    for (const decision of ownDecisions.map((text) => JSON.parse(text))) {
      if (!decisions.has(decision.conflict)) decisions.set(decision.conflict, { ...decision, confirmed: true });
    }
  }
  const rows = (map) => [...map.values()].map((value) => JSON.stringify(value));
  for (const page of pages) {
    await inDatabase(page, `
      stores("changes").clear();
      for (const text of data.changes) stores("changes").add(text);
      const accepted = data.decisions.map((text) => JSON.parse(text));
      stores("decisions").openCursor().onsuccess = ({ target: { result: cursor } }) => {
        if (cursor) {
          const own = JSON.parse(cursor.value);
          const same = accepted.some((other) => other.conflict === own.conflict && other.author === own.author);
          if (own.confirmed || same) cursor.delete();
          cursor.continue();
          return;
        }
        for (const text of data.decisions) stores("decisions").add(text);
      };
    `, { changes: rows(changes), decisions: rows(decisions) });
    await page.reload();
    await page.locator("h1").waitFor();
  }
}

async function edit(page, values) {
  await button(page, "Bearbeiten").click();
  for (const [label, value] of Object.entries(values)) await page.getByRole("dialog").getByLabel(label).fill(value);
  await button(page, "Speichern").click();
  await page.getByRole("dialog").waitFor({ state: "detached" });
}

/** Zwei Browser mit demselben Projekt „Gala“, beide ohne Netz. */
async function twoOffline({ open, context, anotherBrowser }, second = { name: "Kim", mayResolve: false }) {
  const other = await anotherBrowser();
  const alex = await open();
  const kim = await other.open();
  await signIn(alex, "Alex", true);
  await signIn(kim, second.name, second.mayResolve);
  await createProject(alex, { name: "Gala", location: "Halle 1" });
  const admins = second.mayResolve ? ["Alex", second.name] : ["Alex"];
  await exchange([alex, kim], admins);
  await kim.getByRole("link", { name: /Gala/ }).click();
  for (const [page, its] of [[alex, context], [kim, other.context]]) {
    await page.evaluate(() => navigator.serviceWorker.ready);
    await its.setOffline(true);
  }
  return { alex, kim, admins };
}

const card = (page) => page.getByRole("region", { name: "Gala" });
const openConflicts = (page) => page.getByRole("link", { name: "Konflikte (1)" }).click();
const location = (page, text) => page.getByRole("definition").getByText(text, { exact: true });

scenario("zwei Browser ändern ohne Netz dasselbe Feld, der Admin entscheidet", async (browser) => {
  const { alex, kim, admins } = await twoOffline(browser);
  await edit(alex, { Location: "Halle 2" });
  await edit(kim, { Location: "Halle 3" });
  assert.equal(await alex.getByRole("link", { name: /Konflikte/ }).count(), 0);
  await exchange([alex, kim], admins);

  // Bis zur Antwort gilt bei beiden der Stand des Admins, obwohl Kims neuer ist.
  for (const page of [alex, kim]) {
    await location(page, "Halle 2").waitFor();
    await page.getByRole("link", { name: "Gilt vorläufig für Location, zu den Konflikten" }).click();
    await card(page).getByText("Projekt · 1 Angabe offen").waitFor();
    await card(page).locator(".option", { hasText: "Halle 2" }).getByText("Gilt vorläufig").waitFor();
    await card(page).locator(".option", { hasText: "Halle 3" }).getByText(/20\d\d um \d+:\d\d Uhr/).waitFor();
  }
  await card(alex).getByText(/^Du, /).waitFor();
  await card(alex).getByText(/^Kim, /).waitFor();

  // Ohne das Recht gibt es keine Auswahl.
  await kim.getByText("Entscheiden kann, wer das Recht").waitFor();
  assert.equal(await card(kim).getByRole("button", { name: /behalten|auswählen/ }).count(), 0);

  await button(alex, "Die von Kim behalten").click();
  await alex.getByRole("status").getByText("Entschieden.").waitFor();
  await alex.getByText("Alles geklärt").waitFor();
  assert.equal(await heading(alex, "Konflikte").evaluate((title) => title === document.activeElement), true);
  await alex.reload();
  await alex.getByText("Zuletzt entschieden").click();
  await alex.getByText("Gala, Location").waitFor();
  await alex.getByText("Es gilt: Halle 3").waitFor();
  await alex.getByText("Der Server hat es noch nicht bestätigt.").waitFor();

  await exchange([alex, kim], admins);
  await kim.getByText("Zuletzt entschieden").click();
  await kim.getByText(/^Entschieden von: Alex/).waitFor();
  assert.equal(await kim.getByText("noch nicht bestätigt").count(), 0);
  await kim.getByRole("link", { name: "Projekte" }).click();
  await kim.getByRole("link", { name: /Gala.*Halle 3/ }).waitFor();
});

scenario("wer zu spät entscheidet, erfährt wer schneller war und was gilt", async (browser) => {
  const { alex, kim: robin, admins } = await twoOffline(browser, { name: "Robin", mayResolve: true });
  await edit(alex, { Location: "Halle 2" });
  await edit(robin, { Location: "Halle 3" });
  await exchange([alex, robin], admins);
  for (const page of [alex, robin]) {
    await openConflicts(page);
    await button(page, "Meine behalten").click();
    await page.getByText("Alles geklärt").waitFor();
  }
  await exchange([alex, robin], admins);

  await robin.getByText("Gala, Location: Alex hat zuerst entschieden: „Halle 2“.").waitFor();
  assert.equal(await alex.getByRole("alert").count(), 0);
  await robin.getByRole("button", { name: /^Verstanden/ }).click();
  await robin.getByText("hat zuerst entschieden").waitFor({ state: "detached" });
  await robin.reload();
  await robin.getByText("Zuletzt entschieden").click();
  await robin.getByText("Es gilt: Halle 2").waitFor();
  assert.equal(await robin.getByText("hat zuerst entschieden").count(), 0);
});

scenario("in zwei Tabs gilt die erste Antwort", async (browser) => {
  const { alex, kim, admins } = await twoOffline(browser);
  await edit(alex, { Location: "Halle 2" });
  await edit(kim, { Location: "Halle 3" });
  await exchange([alex, kim], admins);
  await openConflicts(alex);
  await button(alex, "Meine behalten").waitFor();
  // Der zweite Tab erfährt nichts von der Antwort, bis er selbst speichert.
  await alex.evaluate(() => { BroadcastChannel.prototype.postMessage = () => {}; });
  const second = await alex.context().newPage();
  await second.goto(alex.url());
  await button(second, "Meine behalten").waitFor();
  await button(alex, "Die von Kim behalten").click();
  await alex.getByText("Alles geklärt").waitFor();
  await button(second, "Meine behalten").click();
  await second.getByText("Du hast das schon entschieden: „Halle 3“.").waitFor();
  await second.getByText("Alles geklärt").waitFor();
});

scenario("mehrere Felder einzeln auswählen", async (browser) => {
  const { alex, kim, admins } = await twoOffline(browser);
  await edit(alex, { Location: "Halle 2", Notiz: "von Alex" });
  await edit(kim, { Location: "Halle 3", Notiz: "von Kim" });
  await exchange([alex, kim], admins);
  await openConflicts(alex);
  await card(alex).getByText("Projekt · 2 Angaben offen").waitFor();
  await button(alex, "Einzeln auswählen").click();
  assert.equal(await button(alex, "Auswahl speichern").isDisabled(), true);
  await alex.getByRole("radio", { name: /Halle 3/ }).check();
  await button(alex, "Auswahl speichern").click();
  await alex.getByText("Entschieden. 1 Angabe ist noch offen.").waitFor();
  await card(alex).getByText("Projekt · 1 Angabe offen").waitFor();
  await alex.getByRole("radio", { name: /von Alex/ }).check();
  await button(alex, "Auswahl speichern").click();
  await alex.getByText("Alles geklärt").waitFor();
  await alex.getByRole("link", { name: "Projekte" }).click();
  await alex.getByRole("link", { name: /Gala/ }).click();
  await location(alex, "Halle 3").waitFor();
  await location(alex, "von Alex").waitFor();
});

scenario("ein Konflikt im Stromplan nennt Art, Name, Angabe und Einheit", async (browser) => {
  const { alex, kim, admins } = await twoOffline(browser);
  const both = [alex, kim];
  await alex.getByRole("link", { name: "Strom", exact: true }).click();
  await button(alex, "Neue Zuleitung").click();
  await alex.getByLabel("Name", { exact: true }).fill("Bühne links");
  await alex.getByLabel("Anschluss", { exact: true }).selectOption("CEE 63 A, Drehstrom");
  await button(alex, "Speichern").click();
  await alex.getByRole("dialog").waitFor({ state: "detached" });
  await exchange(both, admins);

  await kim.getByRole("link", { name: "Strom", exact: true }).click();
  for (const [page, fuse] of [[alex, "32"], [kim, "50"]]) {
    await button(page, "Zuleitung bearbeiten: Bühne links").click();
    await page.getByLabel("Vorsicherung in A, falls kleiner").fill(fuse);
    await button(page, "Speichern").click();
    await page.getByRole("dialog").waitFor({ state: "detached" });
  }
  await exchange(both, admins);

  await openConflicts(alex);
  const feed = alex.getByRole("region", { name: "Bühne links" });
  await feed.getByText("Zuleitung in Gala · 1 Angabe offen").waitFor();
  await feed.locator(".option", { hasText: "32 A" }).waitFor();
  await feed.locator(".option", { hasText: "50 A" }).waitFor();
  await button(alex, "Verlauf von Vorsicherung").click();
  await alex.getByRole("dialog").getByText("Zuleitung Bühne links, Vorsicherung").waitFor();
  await button(alex, "Schließen").click();
  await button(alex, "Die von Kim behalten").click();
  await alex.getByText("Zuletzt entschieden").click();
  await alex.getByText("Zuleitung Bühne links, Vorsicherung").waitFor();
  await alex.getByText("Es gilt: 50 A").waitFor();
});

scenario("löschen gegen ändern: das Projekt lässt sich behalten", async (browser) => {
  const { alex, kim, admins } = await twoOffline(browser);
  await edit(kim, { Location: "Halle 3" });
  await button(alex, "Löschen").click();
  await alex.getByRole("dialog").getByRole("button", { name: "Löschen" }).click();
  await alex.getByText("Noch kein Projekt").waitFor();
  await exchange([alex, kim], admins);

  await openConflicts(alex);
  await card(alex).getByText("Löschen oder behalten?").waitFor();
  await card(alex).getByText("Behalten (geändert: Location)").waitFor();
  await button(alex, "Die von Kim behalten").click();
  await alex.getByText("Alles geklärt").waitFor();
  await alex.getByRole("link", { name: "Projekte" }).click();
  await alex.getByRole("link", { name: /Gala.*Halle 3/ }).waitFor();
});

scenario("Verlauf ansehen und einen alten Stand zurückholen", async (browser) => {
  const page = await browser.open();
  await createProject(page, { name: "Gala", location: "Halle 1" });
  assert.equal(await page.getByRole("button", { name: /^Verlauf/ }).count(), 0);
  await edit(page, { Location: "Halle 2", Notiz: "Strom ab 8 Uhr" });
  await edit(page, { Notiz: "" });
  await button(page, "Verlauf von Location").click();
  const dialog = page.getByRole("dialog");
  assert.deepEqual(await dialog.locator("li b").allTextContents(), ["Halle 2", "Halle 1"]);
  await dialog.locator("li", { hasText: "Halle 2" }).getByText("Gilt jetzt").waitFor();
  await button(page, "Zurückholen: Halle 1").click();
  await page.getByRole("status").getByText("Zurückgeholt.").waitFor();
  await location(page, "Halle 1").waitFor();

  // Auch eine geleerte Angabe ist nicht verloren.
  await button(page, "Verlauf von Notiz").click();
  await button(page, "Zurückholen: Strom ab 8 Uhr").click();
  await location(page, "Strom ab 8 Uhr").waitFor();
  await page.reload();
  await location(page, "Strom ab 8 Uhr").waitFor();
});

scenario("bei einer offenen Frage lässt sich nichts zurückholen", async (browser) => {
  const { alex, kim, admins } = await twoOffline(browser);
  await edit(alex, { Location: "Halle 2" });
  await edit(kim, { Location: "Halle 3" });
  await exchange([alex, kim], admins);
  await openConflicts(alex);
  await button(alex, "Verlauf von Location").click();
  await alex.getByText("Hier muss erst jemand entscheiden").waitFor();
  assert.equal(await alex.getByRole("dialog").locator("li").count(), 3);
  assert.equal(await alex.getByRole("button", { name: /^Zurückholen/ }).count(), 0);
});

scenario("vorhandene Daten bleiben beim Umbau der Datenbank erhalten", async ({ context, server }) => {
  const page = await context.newPage();
  await page.goto(`${server.url}sw.js`);
  await page.evaluate(() => new Promise((resolve, reject) => {
    const opening = indexedDB.open("event-planner", 1);
    opening.onerror = reject;
    opening.onupgradeneeded = () => {
      opening.result.createObjectStore("changes", { autoIncrement: true });
      opening.result.createObjectStore("settings");
    };
    opening.onsuccess = () => {
      const id = (last) => last.padStart(32, "0");
      const transaction = opening.result.transaction("changes", "readwrite");
      transaction.objectStore("changes").add(JSON.stringify({
        id: id("1"), time: 1800000000000, counter: 0, device: id("2"), author: id("3"), project: id("4"),
        object: id("4"), action: { set: { field: "name", value: { text: "Altes Projekt" } } }, seen: [],
        signature: null, confirmed: false,
      }));
      transaction.oncomplete = () => { opening.result.close(); resolve(); };
    };
  }));
  await page.goto(server.url);
  await page.getByRole("link", { name: /Altes Projekt/ }).click();
  await edit(page, { Location: "Halle 1", "Von, mit Aufbau": "2027-01-14", "Bis, mit Abbau": "2027-01-15" });
  await location(page, "Halle 1").waitFor();
});

scenario("Konflikte passen auf ein Handy", async (browser) => {
  const { alex, kim, admins } = await twoOffline(browser);
  await edit(alex, { Location: "Einsehrlangername".repeat(6), Notiz: "a\n".repeat(60) });
  await edit(kim, { Location: "Halle 3", Notiz: "b" });
  await exchange([alex, kim], admins);
  await assertFitsPhone(alex);
  await openConflicts(alex);
  await card(alex).waitFor();
  await assertFitsPhone(alex);
  await button(alex, "Einzeln auswählen").click();
  await assertFitsPhone(alex);
  await button(alex, "Verlauf von Notiz").click();
  await assertFitsPhone(alex);
}, { viewport: { width: 360, height: 640 }, hasTouch: true, isMobile: true });
