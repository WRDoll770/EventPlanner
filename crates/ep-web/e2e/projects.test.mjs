// Klicktest der fertig gebauten Website in Chromium.
// Vorher bauen: trunk build --release (im Ordner crates/ep-web)
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { createServer } from "node:http";
import { createRequire } from "node:module";
import { after, before, test } from "node:test";

const { chromium } = createRequire(import.meta.url)("playwright");
const DIST = new URL("../dist/", import.meta.url);
const TYPES = { html: "text/html", js: "text/javascript", wasm: "application/wasm", css: "text/css", woff2: "font/woff2" };

let browser;
before(async () => { browser = await chromium.launch(); });
after(() => browser.close());

/** Liefert die Website aus. `replaced` ersetzt einzelne Dateien. */
async function serve() {
  const replaced = new Map();
  const server = createServer(async (request, response) => {
    const path = request.url === "/" ? "index.html" : request.url.slice(1);
    try {
      const body = replaced.get(path) ?? (await readFile(new URL(path, DIST)));
      response.writeHead(200, { "content-type": TYPES[path.split(".").pop()] }).end(body);
    } catch {
      response.writeHead(404).end();
    }
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const stop = () => {
    server.closeAllConnections();
    return new Promise((resolve) => server.close(resolve));
  };
  return { url: `http://127.0.0.1:${server.address().port}/`, replaced, stop };
}

/** Startet mit leerem Browserspeicher. Unerwartete Fehler lassen den Test scheitern. */
function scenario(name, run, options = {}) {
  test(name, async () => {
    const server = await serve();
    const context = await browser.newContext({ locale: "de-DE", ...options });
    context.setDefaultTimeout(8000);
    const crashes = [];
    context.on("weberror", (error) => crashes.push(String(error.error())));
    const open = async (hash = "") => {
      const page = await context.newPage();
      await page.goto(server.url + hash);
      await page.locator("h1").waitFor();
      return page;
    };
    try {
      await run({ open, server, context });
      assert.deepEqual(crashes, []);
    } finally {
      await context.close();
      await server.stop();
    }
  });
}

const button = (page, name) => page.getByRole("button", { name, exact: true });
const heading = (page, name) => page.getByRole("heading", { level: 1, name, exact: true });

async function create(page, { name, location = "", first = "2027-01-14", last = "2027-01-18" }) {
  await button(page, "Neues Projekt").click();
  await page.getByLabel("Name", { exact: true }).fill(name);
  await page.getByLabel("Location").fill(location);
  await page.getByLabel("Von, mit Aufbau").fill(first);
  await page.getByLabel("Bis, mit Abbau").fill(last);
  await button(page, "Anlegen").click();
  await heading(page, name).waitFor();
}

scenario("anlegen, ohne Netz neu laden, ändern und noch einmal neu laden", async ({ open, server, context }) => {
  const page = await open();
  await page.getByText("Noch kein Projekt").waitFor();
  await page.evaluate(() => navigator.serviceWorker.ready);
  await create(page, { name: "Winterklang", location: "Stadthalle" });
  await page.getByText("14. bis 18. Jan. 2027 (5 Tage)").waitFor();
  await page.getByText("1 Eintrag wartet auf einen Server").waitFor();

  await server.stop();
  await context.setOffline(true);
  await page.reload();
  await heading(page, "Winterklang").waitFor();
  await button(page, "Bearbeiten").click();
  await page.getByLabel("Location").fill("Kleines Haus");
  await button(page, "Speichern").click();
  await page.getByRole("status").getByText("Projekt gespeichert.").waitFor();

  await page.reload();
  await page.getByRole("definition").getByText("Kleines Haus").waitFor();
  await page.getByRole("link", { name: "Alle Projekte" }).click();
  await page.getByRole("link", { name: /Winterklang.*Kleines Haus/ }).waitFor();
});

scenario("falsche Eingaben werden erklärt, alles nur mit der Tastatur", async ({ open }) => {
  const page = await open();
  await button(page, "Neues Projekt").focus();
  await page.keyboard.press("Enter");
  const name = page.getByLabel("Name", { exact: true });
  const last = page.getByLabel("Bis, mit Abbau");
  await page.waitForFunction(() => document.activeElement?.id === "project-name");
  await page.keyboard.press("Enter");
  for (const text of ["Bitte gib einen Namen ein.", "Bitte wähle den ersten Tag.", "Bitte wähle den letzten Tag."]) {
    await page.getByText(text).waitFor();
  }
  assert.equal(await name.getAttribute("aria-invalid"), "true");
  assert.equal(await name.evaluate((input) => input === document.activeElement), true);

  await page.keyboard.type("Gala");
  await page.getByLabel("Von, mit Aufbau").fill("2027-01-18");
  await last.fill("2027-01-14");
  await page.keyboard.press("Enter");
  await page.getByText("Das Ende liegt vor dem Beginn.").waitFor();
  assert.equal(await page.getByText("Bitte gib einen Namen ein.").count(), 0);

  await last.fill("2027-01-18");
  await page.keyboard.press("Enter");
  await heading(page, "Gala").waitFor();
  await page.getByText("18. Jan. 2027 (1 Tag)").waitFor();
});

scenario("Escape verwirft keine Eingaben ohne Rückfrage", async ({ open }) => {
  const page = await open();
  await button(page, "Neues Projekt").click();
  await page.keyboard.press("Escape");
  await page.getByRole("dialog").waitFor({ state: "detached" });
  // Der Fokus steht wieder dort, wo man war.
  assert.equal(await button(page, "Neues Projekt").evaluate((b) => b === document.activeElement), true);

  await button(page, "Neues Projekt").click();
  await page.keyboard.type("Fast vergessen");
  await page.keyboard.press("Escape");
  await page.getByText("Deine Eingaben sind noch nicht gespeichert.").waitFor();
  assert.equal(await page.getByLabel("Name", { exact: true }).inputValue(), "Fast vergessen");
  await button(page, "Verwerfen").click();
  await page.getByText("Noch kein Projekt").waitFor();
});

scenario("zwei Tabs überschreiben sich nicht unbemerkt", async ({ open }) => {
  const one = await open();
  const two = await open();
  await create(one, { name: "Messe", location: "Halle 1" });
  await two.getByRole("link", { name: /Messe/ }).click();

  await button(one, "Bearbeiten").click();
  await button(two, "Bearbeiten").click();
  await one.getByLabel("Name", { exact: true }).fill("Messe Nord");
  await one.getByLabel("Location").fill("Halle 2");
  await button(one, "Speichern").click();
  await heading(one, "Messe Nord").waitFor();

  // Dasselbe Feld: Es wird nachgefragt, die eigene Eingabe bleibt stehen.
  await two.getByLabel("Name", { exact: true }).fill("Messe Süd");
  await button(two, "Speichern").click();
  await two.getByText("Name: „Messe Nord“").waitFor();
  assert.equal(await two.getByLabel("Name", { exact: true }).inputValue(), "Messe Süd");
  // Unberührte Felder übernehmen den neuen Stand.
  assert.equal(await two.getByLabel("Location").inputValue(), "Halle 2");
  await button(two, "Speichern").click();
  await heading(one, "Messe Süd").waitFor();
  await one.getByRole("definition").getByText("Halle 2").waitFor();

  // Verschiedene Felder: Beide Änderungen bleiben.
  await button(one, "Bearbeiten").click();
  await button(two, "Bearbeiten").click();
  await one.getByLabel("Location").fill("Halle 3");
  await button(one, "Speichern").click();
  await two.getByRole("definition").getByText("Halle 3").waitFor();
  await two.getByLabel("Notiz").fill("Strom ab 8 Uhr");
  await button(two, "Speichern").click();
  await one.getByText("Strom ab 8 Uhr").waitFor();
  await one.getByRole("definition").getByText("Halle 3").waitFor();

  // Löschen wirkt überall, und wer noch bearbeitet, erfährt es.
  await button(two, "Bearbeiten").click();
  await two.getByLabel("Notiz").fill("Zu spät");
  await button(one, "Löschen").click();
  await one.getByRole("dialog").getByRole("button", { name: "Löschen" }).click();
  await one.getByText("Noch kein Projekt").waitFor();
  await button(two, "Speichern").click();
  await two.getByText("Das Projekt wurde inzwischen gelöscht.").waitFor();
  assert.equal(await two.getByLabel("Notiz").inputValue(), "Zu spät");
});

scenario("schlägt das Speichern fehl, bleibt die Eingabe stehen und nichts Halbes zurück", async ({ open }) => {
  const page = await open();
  // Der Speicher läuft beim zweiten Feld voll.
  await page.evaluate(() => {
    const add = IDBObjectStore.prototype.add;
    let calls = 0;
    IDBObjectStore.prototype.add = function (...values) {
      calls += 1;
      if (calls === 2) throw new DOMException("voll", "QuotaExceededError");
      return add.apply(this, values);
    };
  });
  await button(page, "Neues Projekt").click();
  await page.getByLabel("Name", { exact: true }).fill("Gala");
  await page.getByLabel("Von, mit Aufbau").fill("2027-01-14");
  await page.getByLabel("Bis, mit Abbau").fill("2027-01-14");
  await button(page, "Anlegen").click();
  await page.getByText("Nicht gespeichert. Der Speicher für diese Seite ist voll.").waitFor();
  assert.equal(await page.getByLabel("Name", { exact: true }).inputValue(), "Gala");
  const second = await open();
  await second.getByText("Noch kein Projekt").waitFor();
  // Danach klappt es im selben Fenster.
  await button(page, "Anlegen").click();
  await heading(page, "Gala").waitFor();
  await second.getByRole("link", { name: /Gala/ }).waitFor();
});

scenario("beschädigte Daten werden gemeldet und nicht übergangen", async ({ open }) => {
  const page = await open();
  await create(page, { name: "Gala" });
  await page.evaluate(() => new Promise((resolve, reject) => {
    const request = indexedDB.open("event-planner");
    request.onerror = reject;
    request.onsuccess = () => {
      const transaction = request.result.transaction("changes", "readwrite");
      transaction.objectStore("changes").add("kaputt");
      transaction.oncomplete = resolve;
    };
  }));
  await page.reload();
  await heading(page, "Deine Daten lassen sich nicht öffnen").waitFor();
  await page.getByText("beschädigt").waitFor();
});

scenario("suchen, vergangene Projekte und unbekannte Adressen", async ({ open }) => {
  const page = await open();
  const list = page.getByRole("link", { name: "Alle Projekte" });
  await create(page, { name: "Altes Fest", first: "2020-05-01", last: "2020-05-02" });
  await list.click();
  await create(page, { name: "Zukunftsmesse", location: "Halle 9", first: "2090-05-01", last: "2090-05-02" });
  await list.click();
  const old = page.getByRole("link", { name: /Altes Fest/ });
  await page.getByRole("link", { name: /Zukunftsmesse/ }).waitFor();
  assert.equal(await old.isVisible(), false);
  await page.getByText("Vergangene Projekte (1)").click();
  await old.waitFor();

  const search = page.getByLabel("Projekte suchen");
  await search.fill("halle zukunft");
  await page.getByText("Vergangene Projekte").waitFor({ state: "detached" });
  await search.fill("fest");
  await old.waitFor();
  await search.fill("gibt es nicht");
  await page.getByText("Kein Projekt passt zur Suche.").waitFor();

  const wrong = await open("#/projekte/00000000000000000000000000000001");
  await heading(wrong, "Dieses Projekt gibt es hier nicht").waitFor();
  await heading(await open("#/quatsch"), "Diese Seite gibt es nicht").waitFor();
});

scenario("eine neue Fassung der Website startet danach auch ohne Netz", async ({ open, server }) => {
  const page = await open();
  await page.evaluate(() => navigator.serviceWorker.ready);
  const html = await readFile(new URL("index.html", DIST), "utf8");
  const oldStyle = html.match(/style-\w+\.css/)[0];
  server.replaced.set("style-neu.css", await readFile(new URL(oldStyle, DIST)));
  server.replaced.set("index.html", html.replaceAll(oldStyle, "style-neu.css").replace(/ integrity="[^"]*"/g, ""));
  await page.reload();
  await page.waitForFunction(async (old) => {
    const cache = await caches.open("event-planner");
    const files = (await cache.keys()).map((request) => request.url);
    return files.some((file) => file.endsWith("style-neu.css")) && !files.some((file) => file.endsWith(old));
  }, oldStyle);
  await server.stop();
  await page.reload();
  await heading(page, "Projekte").waitFor();
  assert.equal(await page.locator('link[href*="style-neu.css"]').count() > 0, true);
});

scenario("Darstellung folgt dem Gerät oder der eigenen Wahl", async ({ open }) => {
  const page = await open();
  const isDark = () => page.evaluate(() => getComputedStyle(document.body).backgroundColor !== "rgb(255, 255, 255)");
  const choice = page.getByLabel("Darstellung");
  await page.emulateMedia({ colorScheme: "dark" });
  assert.equal(await isDark(), true);
  await page.emulateMedia({ colorScheme: "light" });
  assert.equal(await isDark(), false);

  await choice.selectOption("Dunkel");
  assert.equal(await isDark(), true);
  await page.reload();
  await heading(page, "Projekte").waitFor();
  assert.equal(await isDark(), true);
  assert.equal(await choice.inputValue(), "dark");

  await page.emulateMedia({ colorScheme: "dark" });
  await choice.selectOption("Hell");
  assert.equal(await isDark(), false);
  await choice.selectOption("System");
  assert.equal(await isDark(), true);
});

scenario("passt auf ein Handy", async ({ open }) => {
  const page = await open();
  const check = async () => {
    const problems = await page.evaluate(() => {
      const found = [];
      if (document.documentElement.scrollWidth > innerWidth) found.push("breiter als der Bildschirm");
      for (const element of document.querySelectorAll("a, button, input, select, textarea, summary")) {
        const { height, width, right } = element.getBoundingClientRect();
        if (width > 0 && (height < 44 || right > innerWidth)) found.push(element.outerHTML.slice(0, 80));
      }
      return found;
    });
    assert.deepEqual(problems, []);
  };
  await check();
  await create(page, { name: "Einsehrlangernameohneleerzeichen".repeat(3), location: "Halle ".repeat(20) });
  await check();
  await button(page, "Bearbeiten").click();
  await check();
  await button(page, "Abbrechen").click();
  await page.getByRole("link", { name: "Alle Projekte" }).click();
  await check();
}, { viewport: { width: 360, height: 640 }, hasTouch: true, isMobile: true });
