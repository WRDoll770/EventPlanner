// Gemeinsame Teile der Klicktests für die fertig gebaute Website in Chromium.
// Vorher bauen: trunk build --release (im Ordner crates/ep-web)
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { createServer } from "node:http";
import { createRequire } from "node:module";
import { after, before, test } from "node:test";

const { chromium } = createRequire(import.meta.url)("playwright");
export const DIST = new URL("../dist/", import.meta.url);
const TYPES = { html: "text/html", js: "text/javascript", wasm: "application/wasm", css: "text/css", woff2: "font/woff2" };

let browser;
before(async () => { browser = await chromium.launch({ args: ["--enable-unsafe-swiftshader"] }); });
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

/**
 * Startet mit leerem Browserspeicher. Unerwartete Fehler lassen den Test scheitern.
 * `anotherBrowser` liefert einen zweiten Browser mit eigenem Speicher.
 */
export function scenario(name, run, options = {}) {
  test(name, async () => {
    const server = await serve();
    const contexts = [];
    const crashes = [];
    const anotherBrowser = async () => {
      const context = await browser.newContext({ locale: "de-DE", ...options });
      contexts.push(context);
      context.setDefaultTimeout(8000);
      context.on("weberror", (error) => crashes.push(String(error.error())));
      const open = async (hash = "") => {
        const page = await context.newPage();
        await page.goto(server.url + hash);
        await page.locator("h1").waitFor();
        return page;
      };
      return { open, context };
    };
    try {
      await run({ ...(await anotherBrowser()), server, anotherBrowser });
      assert.deepEqual(crashes, []);
    } finally {
      await Promise.all(contexts.map((context) => context.close()));
      await server.stop();
    }
  });
}

export const button = (page, name) => page.getByRole("button", { name, exact: true });
export const heading = (page, name) => page.getByRole("heading", { level: 1, name, exact: true });

export async function createProject(page, { name, location = "", first = "2027-01-14", last = "2027-01-18" }) {
  await button(page, "Neues Projekt").click();
  await page.getByLabel("Name", { exact: true }).fill(name);
  await page.getByLabel("Location").fill(location);
  await page.getByLabel("Von, mit Aufbau").fill(first);
  await page.getByLabel("Bis, mit Abbau").fill(last);
  await button(page, "Anlegen").click();
  await heading(page, name).waitFor();
}

export const nav = (page, name) => page.getByRole("navigation", { name: "Hauptmenü" }).getByRole("link", { name }).click();

export async function createStock(page, { title, quantity, place = "", specifics = "" }) {
  await nav(page, "Material");
  await button(page, "Neues Material").click();
  await page.getByLabel("Titel", { exact: true }).fill(title);
  await page.getByLabel("Stückzahl").fill(String(quantity));
  await page.getByLabel("Standort", { exact: true }).fill(place);
  await page.getByLabel("Besonderheiten").fill(specifics);
  await button(page, "Anlegen").click();
  await page.getByRole("dialog").waitFor({ state: "detached" });
}

export async function openProject(page, name) {
  await nav(page, "Projekte");
  await page.getByRole("link", { name: new RegExp(name) }).click();
  await heading(page, name).waitFor();
}

/** Drei Schritte ab der Projektseite: öffnen, Menge eingeben, bestätigen. */
export async function plan(page, title, quantity) {
  await button(page, "Material einplanen").click();
  await page.getByRole("dialog").getByLabel(title).fill(String(quantity));
  await button(page, "Einplanen").click();
  await page.getByRole("dialog").waitFor({ state: "detached" });
}

/** Prüft, dass nichts übersteht und alles groß genug zum Tippen ist. */
export async function assertFitsPhone(page) {
  const problems = await page.evaluate(() => {
    const found = [];
    if (document.documentElement.scrollWidth > innerWidth) found.push("breiter als der Bildschirm");
    for (const element of document.querySelectorAll("a, button, input, select, textarea, summary")) {
      // Bei Haken zählt die ganze Beschriftung, denn sie lässt sich mit antippen.
      const target = element.matches("[type=checkbox], [type=radio]") ? element.closest("label") : element;
      const { height, width, right } = target.getBoundingClientRect();
      if (width > 0 && (height < 44 || right > innerWidth)) found.push(element.outerHTML.slice(0, 80));
    }
    return found;
  });
  assert.deepEqual(problems, []);
}
