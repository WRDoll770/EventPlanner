import assert from "node:assert/strict";
import { assertFitsPhone, button, createProject, openProject, scenario } from "./browser.mjs";
import { hall } from "./glb.mjs";

const file = (buffer, name = "halle.glb") => ({ name, mimeType: "model/gltf-binary", buffer });
const openTab = (page) => page.getByRole("link", { name: "3D", exact: true }).click();
const viewer = (page) => page.locator(".mv");

async function choose(page, chosen, label = "Modell wählen") {
  await page.getByLabel(label, { exact: true }).setInputFiles(chosen);
}

async function openModel(page) {
  await button(page, "Modell öffnen").click();
  await page.locator(".mv.ready").waitFor();
}

const shownPosition = async (page) =>
  (await page.locator("[data-id=hudInfo]").textContent()).match(/-?\d+\.\d/g)?.map(Number);

/** Wartet auf eine Bewegung. Ohne Grafikkarte ist sie langsam, darum keine feste Zeit. */
async function until(page, moved) {
  for (let tries = 0; tries < 80; tries++) {
    if (moved(await shownPosition(page))) return;
    await page.waitForTimeout(100);
  }
  throw new Error(`Zu wenig Bewegung: ${await shownPosition(page)}`);
}

/** Wo man steht, sobald sich nichts mehr bewegt. */
async function position(page) {
  const read = () => shownPosition(page);
  let last = null;
  for (let tries = 0; tries < 40; tries++) {
    const now = await read();
    if (now && String(now) === String(last)) return now;
    last = now;
    await page.waitForTimeout(300);
  }
  throw new Error("Die Ansicht kommt nicht zur Ruhe.");
}
const distance = (a, b) => Math.hypot(a[0] - b[0], a[2] - b[2]);

scenario("Modell wählen, hindurchlaufen, auch ohne Netz wiederfinden und entfernen", async ({ open, context, server }) => {
  const page = await open();
  await createProject(page, { name: "Sommerfest" });
  await openTab(page);
  await page.getByText("Noch kein 3D-Modell").waitFor();
  await choose(page, file(hall()));
  await page.getByRole("heading", { name: "halle.glb" }).waitFor();

  await openModel(page);
  const start = await position(page);
  assert.ok(start[0] > 0 && start[0] < 12 && start[2] > 0 && start[2] < 10, `beginnt draußen: ${start}`);
  await page.locator(".mv-start").click();
  await page.locator(".mv.locked").waitFor();
  await page.keyboard.down("KeyW");
  await until(page, (now) => distance(start, now) > 1);
  await page.keyboard.up("KeyW");
  const there = await position(page);
  assert.ok(distance(start, there) > 0.5, `${start} ${there}`);
  assert.ok(there[0] > 0 && there[0] < 12 && there[2] > 0 && there[2] < 10, `durch die Wand: ${there}`);
  await page.evaluate(() => document.exitPointerLock());
  await button(page, "Hier starten").click();
  await button(page, "Schließen").click();
  await viewer(page).waitFor({ state: "detached" });

  // Nach dem Neuladen ohne Netz ist alles noch da, auch der eigene Startpunkt.
  await page.evaluate(() => navigator.serviceWorker.ready);
  await page.waitForFunction(async () =>
    (await (await caches.open("event-planner")).keys()).some(({ url }) => url.includes("model-viewer")));
  await server.stop();
  await context.setOffline(true);
  await page.reload();
  await openModel(page);
  assert.ok(distance(await position(page), there) < 0.3);
  await button(page, "Schließen").click();

  await button(page, "Entfernen").click();
  await button(page.getByRole("dialog"), "Entfernen").click();
  await page.getByText("Noch kein 3D-Modell").waitFor();
  await page.reload();
  await page.getByText("Noch kein 3D-Modell").waitFor();
});

scenario("Falsche Dateien ändern nichts, und jedes Projekt hat sein eigenes Modell", async ({ open }) => {
  const page = await open();
  await createProject(page, { name: "Erstes" });
  await openTab(page);
  await choose(page, file(Buffer.from("kein Modell"), "plan.glb"));
  await page.getByText("Das ist keine .glb-Datei.").waitFor();
  await page.getByText("Noch kein 3D-Modell").waitFor();
  await choose(page, file(hall()));
  await page.getByRole("heading", { name: "halle.glb" }).waitFor();

  // Der Anfang stimmt, der Rest fehlt.
  await choose(page, file(hall().subarray(0, 60), "defekt.glb"), "Anderes Modell wählen");
  await page.getByRole("heading", { name: "defekt.glb" }).waitFor();
  await button(page, "Modell öffnen").click();
  await page.getByText("Das Modell konnte nicht gelesen werden.").waitFor();
  await button(page, "Schließen").click();

  await page.getByRole("link", { name: "Alle Projekte" }).click();
  await createProject(page, { name: "Zweites" });
  await openTab(page);
  await page.getByText("Noch kein 3D-Modell").waitFor();
  await openProject(page, "Erstes");
  await openTab(page);
  await page.getByRole("heading", { name: "defekt.glb" }).waitFor();
});

scenario("Ein fremdes Modell lädt nichts nach und bringt kein HTML mit", async ({ open, context }) => {
  const asked = [];
  context.on("request", (request) => { if (request.url().includes("spion")) asked.push(request.url()); });
  const page = await open();
  await createProject(page, { name: "Sommerfest" });
  await openTab(page);
  const name = "<img src=spion.png>";
  await choose(page, file(hall([[name, [5, 0, 5], [1, 1, 1]]], "http://127.0.0.1:9/spion.png")));
  await openModel(page);
  await page.locator(".mv-tree").getByText(name).waitFor();
  assert.equal(await page.locator(".mv-tree img").count(), 0);
  assert.deepEqual(asked, []);
});

scenario("Wer die Website schon vorher benutzt hat, kann auch ein Modell speichern", async ({ open, context, server }) => {
  const old = await context.newPage();
  await old.goto(`${server.url}archivo-LICENSE.txt`);
  await old.evaluate(() => new Promise((resolve, reject) => {
    const request = indexedDB.open("event-planner", 2);
    request.onupgradeneeded = () => {
      for (const name of ["changes", "decisions"]) request.result.createObjectStore(name, { autoIncrement: true });
      request.result.createObjectStore("settings");
    };
    request.onsuccess = () => { request.result.close(); resolve(); };
    request.onerror = reject;
  }));
  const page = await open();
  await createProject(page, { name: "Sommerfest" });
  await openTab(page);
  await choose(page, file(hall()));
  await page.getByRole("heading", { name: "halle.glb" }).waitFor();
});

const phone = { viewport: { width: 390, height: 664 }, hasTouch: true, isMobile: true };
scenario("Am Handy mit zwei Fingern laufen und umsehen, antippen und ausblenden", async ({ open, context }) => {
  const page = await open();
  await createProject(page, { name: "Sommerfest" });
  await openTab(page);
  await choose(page, file(hall()));
  await page.getByRole("heading", { name: "halle.glb" }).waitFor();
  await assertFitsPhone(page);
  await openModel(page);
  await page.locator(".mv.touch").waitFor();
  const start = await position(page);

  const input = await context.newCDPSession(page);
  const send = (type, ...touchPoints) => input.send("Input.dispatchTouchEvent", { type, touchPoints });
  const middle = async (id) => {
    const { x, y, width, height } = await page.locator(`[data-id=${id}]`).boundingBox();
    return { x: x + width / 2, y: y + height / 2 };
  };
  const stick = await middle("stick");
  const walking = { x: stick.x, y: stick.y - 40, id: 1 };
  await send("touchStart", { ...stick, id: 1 });
  await send("touchMove", walking);
  await send("touchStart", walking, { x: 250, y: 250, id: 2 });
  await send("touchMove", walking, { x: 200, y: 250, id: 2 });
  await until(page, (now) => distance(start, now) > 0.6);
  await send("touchEnd");
  const there = await position(page);
  assert.ok(distance(start, there) > 0.4, `${start} ${there}`);

  await page.touchscreen.tap(195, 330);
  await page.locator(".mv-picked").getByText(/Wand|Boden|Decke/).waitFor();
  await page.locator(".mv-picked").getByRole("button", { name: "Ausblenden" }).tap();
  await page.locator(".mv-picked").waitFor({ state: "hidden" });

  await page.getByRole("button", { name: "Gehen", exact: true }).tap();
  await send("touchStart", { ...(await middle("up")), id: 3 });
  await until(page, (now) => now[1] > there[1] + 0.3);
  await send("touchEnd");
  assert.ok((await position(page))[1] > there[1] + 0.1);

  await button(page, "Menü").tap();
  assert.equal(await page.locator(".mv-tree input:not(:checked)").count(), 1);
}, phone);

scenario("Wischen dreht den Blick in Richtung des Fingers", async ({ open, context }) => {
  const page = await open();
  await createProject(page, { name: "Sommerfest" });
  await openTab(page);
  await choose(page, file(hall()));
  await openModel(page);
  const input = await context.newCDPSession(page);
  const send = (type, ...touchPoints) => input.send("Input.dispatchTouchEvent", { type, touchPoints });
  const swipe = async (dx, dy) => {
    await send("touchStart", { x: 190, y: 250, id: 1 });
    for (let step = 1; step <= 5; step++) await send("touchMove", { x: 190 + (dx * step) / 5, y: 250 + (dy * step) / 5, id: 1 });
    await send("touchEnd");
  };
  /** Läuft geradeaus und liefert die Richtung. */
  const walk = async () => {
    const from = await position(page);
    const { x, y, width, height } = await page.locator("[data-id=stick]").boundingBox();
    const middle = { x: x + width / 2, y: y + height / 2, id: 1 };
    await send("touchStart", middle);
    await send("touchMove", { ...middle, y: middle.y - 40 });
    await until(page, (now) => distance(from, now) > 1);
    await send("touchEnd");
    const to = await position(page);
    return [to[0] - from[0], to[2] - from[2]];
  };

  const before = await walk();
  await swipe(150, 0);
  const after = await walk();
  assert.ok(before[0] * after[1] - before[1] * after[0] > 0, `nicht nach rechts: ${before} ${after}`);

  await swipe(0, 340);
  await page.touchscreen.tap(195, 330);
  await page.locator(".mv-picked").getByText("Boden").waitFor();
}, phone);

scenario("Die Desktop-App sagt, dass es dort noch keine Modelle gibt", async ({ open, anotherBrowser }) => {
  const website = await open();
  await createProject(website, { name: "Sommerfest" });
  const entries = await website.evaluate(() => new Promise((resolve, reject) => {
    const request = indexedDB.open("event-planner");
    request.onerror = reject;
    request.onsuccess = () => {
      const all = request.result.transaction("changes").objectStore("changes").getAll();
      all.onsuccess = () => { request.result.close(); resolve(all.result); };
    };
  }));

  // So antwortet die App der Seite in ihrem Fenster.
  const id = "0".repeat(31) + "7";
  const known = { entries, decisions: [], device: id, author: id, may_resolve: false, resolves_in: {}, names: {}, absent: {}, done: true };
  const received = { version: 1, folder: "/Musterordner", files: [] };
  const answers = { overview: { version: 1, data: 0, place: "local" }, load: known, received, find_update: null };
  const app = await anotherBrowser();
  await app.context.addInitScript((answers) => {
    window.__TAURI__ = { core: { invoke: async (command) => answers[command] } };
  }, answers);
  const page = await app.open();
  await openProject(page, "Sommerfest");
  await openTab(page);
  await page.getByRole("heading", { name: "3D-Modelle gibt es in der Desktop-App noch nicht" }).waitFor();
  assert.equal(await page.locator("input[type=file]").count(), 0);
});
