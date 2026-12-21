// Prüft eine fertig gebaute Probe in Chromium: anlegen, Netz aus, neu load, noch da.
// Aufruf: node test/browser.mjs leptos
import { createServer } from "node:http";
import { readFile, stat } from "node:fs/promises";
import { brotliCompressSync, gzipSync } from "node:zlib";
import { readdirSync, readFileSync } from "node:fs";
import { createRequire } from "node:module";
import assert from "node:assert/strict";

process.on("unhandledRejection", (error) => { console.error(error); process.exit(1); });
const { chromium } = createRequire(import.meta.url)("playwright");
const name = process.argv[2];
const dist = new URL(`../${name}/dist/`, import.meta.url);
const types = { html: "text/html", js: "text/javascript", wasm: "application/wasm", css: "text/css" };

const server = createServer(async (request, response) => {
  const path = request.url === "/" ? "index.html" : request.url.slice(1);
  try {
    const body = await readFile(new URL(path, dist));
    response.writeHead(200, { "content-type": types[path.split(".").pop()] }).end(body);
  } catch {
    response.writeHead(404).end();
  }
});
await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
const url = `http://127.0.0.1:${server.address().port}/`;

const browser = await chromium.launch();
const context = await browser.newContext();
context.setDefaultTimeout(8000);
const page = await context.newPage();
const errors = [];
page.on("pageerror", (error) => errors.push(String(error)));
if (process.env.DEBUG) page.on("console", (m) => console.error(m.text()));

await page.goto(url);
await page.evaluate(() => navigator.serviceWorker.ready);

// Leere Eingabe wird abgelehnt und als Meldung ausgegeben.
await page.getByRole("button", { name: "Projekt anlegen" }).click();
await page.getByRole("alert").getByText("Bitte gib einen Titel ein.").waitFor();

// Nur mit der Tastatur anlegen.
const create = async (title) => {
  await page.getByLabel("Titel").focus();
  await page.keyboard.type(title);
  await page.keyboard.press("Tab");
  await page.keyboard.type("Halle 1");
  await page.keyboard.press("Tab");
  await page.keyboard.press("Enter");
  await page.getByRole("status").getByText(`„${title}“ ist gespeichert.`).waitFor();
  assert.equal(await page.getByLabel("Titel").inputValue(), "");
};
await create("Sommerfest");

// Server beenden und Netz trennen: Die Seite muss trotzdem starten.
server.closeAllConnections();
await new Promise((resolve) => server.close(resolve));
await context.setOffline(true);
await page.reload();
await page.getByRole("listitem").getByText("Sommerfest, Halle 1").waitFor();
await create("Herbstmarkt");
await page.reload();
await page.getByRole("listitem").nth(1).waitFor();
assert.deepEqual(await page.getByRole("listitem").allTextContents(), [
  "Sommerfest, Halle 1",
  "Herbstmarkt, Halle 1",
]);

// WebGL2 ist über das Canvas-Element des Frameworks erreichbar.
assert.equal(
  await page.getByRole("img", { name: "WebGL-Fläche" }).evaluate((c) => c.getContext("webgl2") !== null),
  true,
);
const tree = await page.locator("main").ariaSnapshot();
await browser.close();
assert.deepEqual(errors, []);

const sizes = { raw: 0, gzip: 0, brotli: 0 };
for (const file of readdirSync(dist, { recursive: true })) {
  if (!file.includes(".")) continue;
  const body = readFileSync(new URL(file, dist));
  sizes.raw += body.length;
  sizes.gzip += gzipSync(body, { level: 9 }).length;
  sizes.brotli += brotliCompressSync(body).length;
}
console.log(JSON.stringify({ name, ok: true, sizes, tree }, null, 1));
