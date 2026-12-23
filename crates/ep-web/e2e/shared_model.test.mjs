// Klicktests für das gemeinsame 3D-Modell mit dem echten Server.
import assert from "node:assert/strict";
import { assertFitsPhone, button, createAccount, createProject, grant, openProject, scenario, serveApp, setUp, signIn } from "./browser.mjs";
import { hall } from "./glb.mjs";

const PHONE = { width: 390, height: 844 };
const file = (name, extra = []) => ({ name, mimeType: "model/gltf-binary", buffer: hall(extra) });
const tent = (name = "zelt.glb") => file(name, [["Bühne", [3, 0, 3], [2, 1, 2]]]);
const openTab = (page) => page.getByRole("link", { name: "3D", exact: true }).click();
const title = (page, name) => page.getByRole("heading", { level: 2, name, exact: true }).waitFor();
const choose = (page, chosen, label = "Modell wählen") => page.getByLabel(label, { exact: true }).setInputFiles(chosen);
const forAll = (page) => page.getByText("Alle im Projekt sehen dieses Modell.").waitFor();
const onlyHere = (page) => page.getByText("liegt nur in diesem Browser");
const allSent = (page) => page.getByText("Alles ist auf dem Server").waitFor();

async function openModel(page, name = "Modell öffnen") {
  await button(page, name).click();
  await page.locator(".mv.ready").waitFor();
}
const closeModel = async (page) => {
  await button(page, "Schließen").click();
  await page.locator(".mv").waitFor({ state: "detached" });
};

const shownPosition = async (page) =>
  (await page.locator("[data-id=hudInfo]").textContent()).match(/-?\d+\.\d/g)?.map(Number);
/** Wo man steht, sobald sich nichts mehr bewegt. */
async function position(page) {
  let last = null;
  for (let tries = 0; tries < 40; tries++) {
    const now = await shownPosition(page);
    if (now && String(now) === String(last)) return now;
    last = now;
    await page.waitForTimeout(300);
  }
  throw new Error("Die Ansicht kommt nicht zur Ruhe.");
}
const distance = (a, b) => Math.hypot(a[0] - b[0], a[2] - b[2]);

/** Läuft ein Stück und macht die Stelle zum Startpunkt. */
async function moveStart(page) {
  const before = await position(page);
  await page.locator(".mv-start").click();
  await page.locator(".mv.locked").waitFor();
  await page.keyboard.down("KeyW");
  for (let tries = 0; tries < 80 && distance(before, await shownPosition(page)) < 1; tries++) await page.waitForTimeout(100);
  await page.keyboard.up("KeyW");
  const there = await position(page);
  assert.ok(distance(before, there) > 0.5, `${before} ${there}`);
  await page.evaluate(() => document.exitPointerLock());
  await button(page, "Hier starten").click();
  return there;
}

/** Kim ist Admin mit einem Projekt, Alex sitzt an einem zweiten Browser und hat noch keine Rechte. */
async function two({ open, server, anotherBrowser }) {
  const kim = await open();
  await setUp(kim, server);
  await createProject(kim, { name: "Sommerfest" });
  await createAccount(kim, "Alex");
  const other = await anotherBrowser();
  const alex = await other.open();
  await signIn(alex, "Alex");
  for (const page of [kim, alex]) {
    await openProject(page, "Sommerfest");
    await openTab(page);
    await page.getByText("Noch kein 3D-Modell").waitFor();
  }
  return { kim, alex, alexContext: other.context };
}

/** Legt ein eigenes Modell so ab wie die Website vor den gemeinsamen Modellen. */
const putOldModel = (page, name, bytes, start) =>
  page.evaluate(async ([name, bytes, start]) => {
    const project = location.hash.match(/[0-9a-f]{32}/)[0];
    const account = localStorage.getItem("account-id");
    const database = await new Promise((resolve, reject) => {
      const request = indexedDB.open(`event-planner-${account}`);
      request.onsuccess = () => resolve(request.result);
      request.onerror = reject;
    });
    const transaction = database.transaction("models", "readwrite");
    const models = transaction.objectStore("models");
    models.put({ name, data: new Uint8Array(bytes).buffer }, project);
    if (start) models.put(JSON.stringify(start), `${project}/start`);
    await new Promise((resolve) => { transaction.oncomplete = resolve; });
    database.close();
  }, [name, [...bytes], start]);

scenario("Einer wählt ein Modell, der andere öffnet es, auch ohne Netz und am selben Startpunkt", async (setting) => {
  const { kim, alex, alexContext } = await two(setting);
  await choose(kim, file("halle.glb"));
  await forAll(kim);
  assert.equal(await onlyHere(kim).count(), 0);

  await title(alex, "halle.glb");
  await forAll(alex);
  assert.equal(await onlyHere(alex).count(), 0);
  await openModel(alex);
  await closeModel(alex);
  await alex.getByText("öffnet auch ohne Netz").waitFor();

  await openModel(kim);
  const there = await moveStart(kim);
  await closeModel(kim);
  await allSent(kim);
  // Der neue Startpunkt ist da, sobald er im Verlauf von Alex steht.
  await alex.waitForFunction(async () => {
    const database = await new Promise((resolve) => {
      const request = indexedDB.open(`event-planner-${localStorage.getItem("account-id")}`);
      request.onsuccess = () => resolve(request.result);
    });
    const all = database.transaction("changes").objectStore("changes").getAll();
    await new Promise((resolve) => { all.onsuccess = resolve; });
    database.close();
    return JSON.stringify(all.result).includes("model.start");
  });

  await alex.setViewportSize(PHONE);
  await assertFitsPhone(alex);
  await alex.evaluate(() => navigator.serviceWorker.ready);
  await alex.waitForFunction(async () =>
    (await (await caches.open("event-planner")).keys()).some(({ url }) => url.includes("model-viewer")));
  await alexContext.setOffline(true);
  await alex.reload();
  await title(alex, "halle.glb");
  await openModel(alex);
  assert.ok(distance(await position(alex), there) < 0.3);
  await closeModel(alex);

  // Inzwischen gibt es ein neues. Ohne Netz bleibt das vorige nutzbar.
  await alexContext.setOffline(false);
  await choose(kim, tent(), "Anderes Modell wählen");
  await title(kim, "zelt.glb");
  await forAll(kim);
  await title(alex, "zelt.glb");
  await alexContext.setOffline(true);
  await alex.getByText("lässt sich nur das vorige öffnen").waitFor();
  assert.ok(await button(alex, "Modell öffnen").isDisabled());
  await openModel(alex, "„halle.glb“ öffnen");
  await closeModel(alex);
  await alexContext.setOffline(false);
  await alex.getByText("Es wird beim ersten Öffnen geladen").waitFor();
  await openModel(alex);
  await alex.locator(".mv-tree").getByText("Bühne").waitFor({ state: "attached" });
  await closeModel(alex);

  // Entfernen gilt für alle, und der Verlauf holt es zurück.
  await button(kim, "Entfernen").click();
  await kim.getByText("Es verschwindet für alle im Projekt.").waitFor();
  await button(kim.getByRole("dialog"), "Entfernen").click();
  for (const page of [kim, alex]) await page.getByText("Noch kein 3D-Modell").waitFor();
  await kim.getByRole("button", { name: "Verlauf von 3D-Modell" }).click();
  await kim.getByRole("button", { name: /^Zurückholen: halle\.glb/ }).click();
  for (const page of [kim, alex]) await title(page, "halle.glb");
  await openModel(kim);
}, { serve: serveApp });

scenario("Ohne Netz gewählt geht das Modell später zum Server, und ohne Recht bleibt es hier", async (setting) => {
  const { kim, alex, alexContext } = await two(setting);
  await choose(alex, file("alex.glb"));
  await alex.getByText("Dir fehlt das Recht „Projekte bearbeiten“.").waitFor();
  await onlyHere(alex).waitFor();
  await openModel(alex);
  await closeModel(alex);
  await alex.setViewportSize(PHONE);
  await assertFitsPhone(alex);
  await kim.getByText("Noch kein 3D-Modell").waitFor();

  await grant(kim, "Alex", "edit_projects");
  await alexContext.setOffline(true);
  await alex.getByText("Offline").first().waitFor();
  await choose(alex, tent(), "Anderes Modell wählen");
  await title(alex, "zelt.glb");
  await alex.getByText("sobald die Verbindung zum Server steht").waitFor();
  await onlyHere(alex).waitFor();
  await openModel(alex);
  await closeModel(alex);
  await alexContext.setOffline(false);
  await alex.reload();
  await forAll(alex);
  await title(kim, "zelt.glb");
  await openModel(kim);
}, { serve: serveApp });

scenario("Ein Modell von früher bleibt da und kommt auf Wunsch zu allen", async (setting) => {
  const { kim, alex } = await two(setting);
  await grant(kim, "Alex", "edit_projects");
  const start = { x: 2, y: 0, z: 2, yaw: 0, pitch: 0, mode: "walk" };
  await putOldModel(kim, "alt.glb", hall(), start);
  await kim.reload();
  await title(kim, "alt.glb");
  await onlyHere(kim).waitFor();

  // Ein gemeinsames verdrängt es nicht.
  await choose(alex, tent());
  await title(kim, "zelt.glb");
  await kim.getByText("„alt.glb“ liegt nur in diesem Browser.").waitFor();
  await openModel(kim, "Eigenes Modell öffnen");
  await closeModel(kim);
  await kim.setViewportSize(PHONE);
  await assertFitsPhone(kim);

  await button(kim, "Dieses für alle verwenden").click();
  await title(alex, "alt.glb");
  await forAll(kim);
  assert.equal(await onlyHere(kim).count(), 0);
  await openModel(alex);
  const there = await position(alex);
  assert.ok(distance(there, [2, 0, 2]) < 0.3, String(there));
}, { serve: serveApp });

scenario("Kommt beim Hochladen jemand zuvor, verliert niemand sein Modell", async (setting) => {
  const { kim, alex, alexContext } = await two(setting);
  await grant(kim, "Alex", "edit_projects");
  // Das Hochladen hängt, der Abgleich läuft weiter.
  await alexContext.route("**/api/files/upload*", (route) => route.abort());
  await choose(alex, tent());
  await title(alex, "zelt.glb");
  await choose(kim, file("halle.glb"));
  await forAll(kim);
  await alexContext.unroute("**/api/files/upload*");
  await title(alex, "halle.glb");
  await alex.getByText("„zelt.glb“ liegt nur in diesem Browser.").waitFor();
  await alex.getByText("weil inzwischen jemand anderes das Modell geändert hat").waitFor();
  await button(alex, "Eigenes Modell verwerfen").click();
  await button(alex.getByRole("dialog"), "Entfernen").click();
  await onlyHere(alex).waitFor({ state: "detached" });
  await title(kim, "halle.glb");
}, { serve: serveApp });

scenario("Die Ausrichtung im DMX-Plan gilt für alle, das Einblenden nur für einen selbst", async (setting) => {
  const { kim, alex } = await two(setting);
  await choose(kim, file("halle.glb"));
  await forAll(kim);
  await title(alex, "halle.glb");
  const show = async (page) => {
    await page.getByRole("link", { name: "DMX", exact: true }).click();
    await page.getByLabel("3D", { exact: true }).check();
    await page.getByLabel("Location zeigen").waitFor();
  };
  await kim.getByRole("link", { name: "DMX", exact: true }).click();
  await button(kim, "Neuer Node").click();
  await kim.getByLabel("Name", { exact: true }).fill("Links");
  await button(kim.getByRole("dialog"), "Speichern").click();
  await kim.getByRole("dialog").waitFor({ state: "detached" });
  await show(kim);
  await kim.getByLabel("Location zeigen").check();
  await kim.getByText("Sie gilt für alle im Projekt.").waitFor();
  await kim.getByLabel("Location drehen in Grad").fill("30");
  await kim.getByLabel("Location drehen in Grad").press("Tab");
  await allSent(kim);

  await show(alex);
  assert.equal(await alex.getByLabel("Location zeigen").isChecked(), false);
  await alex.getByLabel("Location zeigen").check();
  await alex.getByText("Sie gilt für alle im Projekt.").waitFor();
  assert.equal(await alex.getByLabel("Location drehen in Grad").inputValue(), "30");
  // Auch während der Plan offen ist.
  await kim.getByLabel("Location quer in m").fill("7.5");
  await kim.getByLabel("Location quer in m").press("Tab");
  await alex.waitForFunction(() =>
    [...document.querySelectorAll(".location input")].some((input) => input.value === "7.5"));
}, { serve: serveApp });

scenario("Ohne Anmeldung gibt der Server weder Modell noch Namen heraus", async ({ open, server }) => {
  const kim = await open();
  await setUp(kim, server);
  await createProject(kim, { name: "Sommerfest" });
  await openTab(kim);
  const asked = kim.waitForRequest((request) => request.url().includes("api/models/content"));
  await choose(kim, file("geheime-halle.glb"));
  await forAll(kim);
  // Der eigene Browser hat es schon. Erst ein leerer lädt es herunter.
  await kim.evaluate(async () => {
    const database = await new Promise((resolve) => {
      const request = indexedDB.open(`event-planner-${localStorage.getItem("account-id")}`);
      request.onsuccess = () => resolve(request.result);
    });
    const transaction = database.transaction("models", "readwrite");
    transaction.objectStore("models").clear();
    await new Promise((resolve) => { transaction.oncomplete = resolve; });
    database.close();
  });
  await kim.reload();
  await openModel(kim);
  const address = (await asked).url();
  const answer = await fetch(address);
  assert.equal(answer.status, 401);
  const everything = (await answer.text()) + JSON.stringify([...answer.headers]);
  assert.ok(!everything.includes("halle"), everything);
  assert.equal(await kim.evaluate(async (address) => (await fetch(address)).status, address), 200);
}, { serve: serveApp });
