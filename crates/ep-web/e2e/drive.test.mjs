// Klicktests für Backups in Google Drive, mit einem nachgebauten Google.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtemp, readdir, rm } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after } from "node:test";
import { fileURLToPath } from "node:url";

import { SERVER, assertFitsPhone, button, createAccount, heading, scenario, serveApp, setUp, signIn } from "./browser.mjs";

const folder = await mkdtemp(join(tmpdir(), "ep-web-drive-"));
after(() => rm(folder, { recursive: true }));
const key = execFileSync(fileURLToPath(SERVER), ["backup-key"], { encoding: "utf8" }).trim();
// Zum Ansehen: EP_SCREENSHOTS=/pfad/zu/ordner npm test
const SCREENSHOTS = process.env.EP_SCREENSHOTS;
const picture = async (page, name) => {
  if (!SCREENSHOTS) return;
  for (const colorScheme of ["light", "dark"]) {
    await page.emulateMedia({ colorScheme });
    await page.screenshot({ path: join(SCREENSHOTS, `${name}-${colorScheme === "dark" ? "dunkel" : "hell"}.png`), fullPage: true });
  }
  await page.emulateMedia({ colorScheme: "light" });
};

/** Nur so viel von Google, wie der Server braucht. Einzelheiten prüft `backup/drive/tests.rs`. */
async function startGoogle() {
  const google = { files: new Map(), uploads: new Map(), isFull: false, number: 0, revoked: 0 };
  const server = createServer(async (request, response) => {
    const parts = [];
    for await (const part of request) parts.push(part);
    const body = Buffer.concat(parts);
    const url = new URL(request.url, google.url);
    const json = (value, status = 200) =>
      response.writeHead(status, { "content-type": "application/json" }).end(JSON.stringify(value));
    if (url.pathname === "/auth") {
      const back = new URL(url.searchParams.get("redirect_uri"));
      back.search = new URLSearchParams({ state: url.searchParams.get("state"), code: "ein-code" });
      response.writeHead(200, { "content-type": "text/html" }).end(`<h1>Google</h1><a href="${back}">Zulassen</a>`);
    } else if (url.pathname === "/token") {
      json({ access_token: "zugriff", refresh_token: "dauerhaft", expires_in: 3599, scope: "https://www.googleapis.com/auth/drive.file" });
    } else if (url.pathname === "/revoke") {
      google.revoked++;
      json({});
    } else if (google.isFull) {
      json({ error: { errors: [{ reason: "storageQuotaExceeded" }] } }, 403);
    } else if (url.pathname === "/drive/v3/about") {
      json({ user: { emailAddress: "team@example.com" } });
    } else if (url.pathname.startsWith("/session/")) {
      const id = url.pathname.split("/").at(-1);
      const upload = google.uploads.get(id);
      upload.content = Buffer.concat([upload.content, body]);
      const size = upload.content.length;
      if (size < upload.size) {
        response.writeHead(308, { range: `bytes=0-${size - 1}` }).end();
      } else {
        google.files.set(id, upload.name);
        json({ id, name: upload.name, size: String(size) });
      }
    } else if (url.pathname === "/upload/drive/v3/files") {
      const id = `datei${++google.number}`;
      const size = Number(request.headers["x-upload-content-length"]);
      google.uploads.set(id, { name: JSON.parse(body).name, size, content: Buffer.alloc(0) });
      response.writeHead(200, { location: `${google.url}/session/${id}` }).end();
    } else if (url.pathname === "/drive/v3/files" && request.method === "POST") {
      json({ id: "ordner" });
    } else if (url.pathname === "/drive/v3/files") {
      json({ files: [...google.files].map(([id, name]) => ({ id, name, size: String(google.uploads.get(id).size) })) });
    } else if (url.searchParams.get("alt") === "media") {
      const [first, last] = request.headers.range.match(/\d+/g).map(Number);
      const { content } = google.uploads.get(url.pathname.split("/").at(-1));
      response.writeHead(206).end(content.subarray(first, last + 1));
    } else {
      json({ trashed: false });
    }
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  google.url = `http://127.0.0.1:${server.address().port}`;
  google.stop = () => {
    server.closeAllConnections();
    return new Promise((resolve) => server.close(resolve));
  };
  return google;
}

const google = await startGoogle();
after(google.stop);

const PHONE = { width: 360, height: 740 };
const settings = { EP_BACKUP_KEY: key, EP_BACKUP_DIR: folder, EP_GOOGLE_TEST_ADDRESS: google.url };
const serve = () => serveApp({ settings });
const section = (page, name) => page.locator("section").filter({ has: page.getByRole("heading", { name, exact: true }) });

scenario("Google Drive einrichten, einstellen, anhalten und trennen", async ({ open, server }) => {
  const page = await open();
  await setUp(page, server);
  await page.getByRole("link", { name: "Personen" }).click();
  await page.getByRole("link", { name: "Backups", exact: true }).click();
  await heading(page, "Backups").waitFor();
  await page.getByText("Nicht verbunden").waitFor();
  await page.getByText("So geht es in der Google Cloud").click();
  await page.getByText(`${server.url}api/backups/drive/callback`).waitFor();
  await assertFitsPhone(page);
  assert.ok(await page.getByRole("link", { name: "Mit Google verbinden" }).isHidden());
  await picture(page, "einrichten-handy");

  await button(page, "Eintragen").click();
  await button(page, "Speichern").click();
  await page.getByText("Bitte trag die Client-ID ein.").waitFor();
  await page.getByLabel("Client-ID").fill("beispiel.apps.googleusercontent.com");
  await button(page, "Speichern").click();
  await page.getByText("Bitte trag das Client-Secret ein.").waitFor();
  await page.getByLabel("Client-Secret").fill("ein-geheimnis");
  await button(page, "Speichern").click();
  await page.getByText("Gespeichert, wird nicht mehr angezeigt").waitFor();
  await page.getByRole("link", { name: "Mit Google verbinden" }).click();
  await page.getByRole("link", { name: "Zulassen" }).click();

  // Danach geht das neueste Backup gleich hoch.
  await heading(page, "Backups").waitFor();
  await page.getByText("team@example.com").waitFor();
  await page.getByText("Das Hochladen läuft von selbst.").waitFor();
  const local = (await readdir(folder)).filter((name) => name.endsWith(".tar.age"));
  assert.deepEqual([...google.files.values()], local);
  await assertFitsPhone(page);
  await picture(page, "verbunden-handy");
  await page.setViewportSize({ width: 1280, height: 900 });
  await picture(page, "verbunden");
  await page.setViewportSize(PHONE);

  await button(section(page, "Zeiten und Anzahl"), "Ändern").click();
  await page.getByLabel("Uhrzeit").fill("22:30");
  for (const day of ["Di", "Mi", "Do", "Sa", "So"]) await page.getByLabel(day, { exact: true }).uncheck();
  await page.getByLabel("So viele Backups bleiben in Drive").fill("");
  await button(page, "Speichern").click();
  await page.getByText("Bitte trag eine Zahl von 1 bis 365 ein.").waitFor();
  await page.getByLabel("So viele Backups bleiben in Drive").fill("3");
  await page.getByText("Ein Backup hat gerade").waitFor();
  await page.getByText("Bitte trag eine Zahl von 1 bis 365 ein.").waitFor({ state: "hidden" });
  await assertFitsPhone(page);
  // Kein Wochentag ragt aus seinem Feld oder über den nächsten.
  assert.ok(await page.locator(".weekdays label").evaluateAll((labels) => labels.length === 7
    && labels.every((label) => label.scrollWidth <= label.clientWidth && label.firstElementChild.getBoundingClientRect().left >= label.getBoundingClientRect().left)));
  await picture(page, "zeiten-handy");
  await button(page, "Speichern").click();
  await page.getByText("Mo, Fr um 22:30 Uhr").waitFor();
  await page.getByText("Die 3 neuesten Backups").waitFor();

  await button(page, "Anhalten").click();
  await page.getByText("Der Server lädt nichts hoch.").waitFor();
  assert.ok(await button(page, "Jetzt hochladen").isDisabled());
  // Alles übersteht einen Neustart.
  await server.halt();
  await server.restart();
  await page.reload();
  await page.getByText("Der Server lädt nichts hoch.").waitFor({ timeout: 20_000 });
  await page.getByText("Mo, Fr um 22:30 Uhr").waitFor();
  await button(page, "Fortsetzen").click();
  await page.getByText("Das Hochladen läuft von selbst.").waitFor();

  google.isFull = true;
  await button(page, "Jetzt hochladen").click();
  await page.getByRole("status").filter({ hasText: /^Der Speicherplatz bei Google reicht nicht\./ }).waitFor();
  await picture(page, "gescheitert-handy");
  google.isFull = false;
  await button(page, "Jetzt hochladen").click();
  await page.getByText("Das Hochladen läuft von selbst.").waitFor();

  await button(page, "Trennen").click();
  await page.getByText("Das trifft auch andere Server.").waitFor();
  await assertFitsPhone(page);
  await picture(page, "trennen-handy");
  assert.equal(google.revoked, 0);
  await button(page.getByRole("dialog"), "Abbrechen").click();
  await page.getByText("Das Hochladen läuft von selbst.").waitFor();
  await button(page, "Trennen").click();
  await button(page.getByRole("dialog"), "Trennen").click();
  await page.getByText("Nicht verbunden").waitFor();
  for (let attempt = 0; attempt < 100 && !google.revoked; attempt++) await page.waitForTimeout(100);
  assert.equal(google.revoked, 1);
  assert.equal(google.files.size, 1);
}, { serve, viewport: PHONE, ...(SCREENSHOTS && { deviceScaleFactor: 2 }) });

scenario("Backups sehen nur Admins", async ({ open, server, anotherBrowser }) => {
  const page = await open();
  await setUp(page, server);
  await createAccount(page, "Alex");
  const alex = await (await anotherBrowser()).open();
  await signIn(alex, "Alex");
  await alex.getByText("Alles ist auf dem Server").waitFor();
  await alex.evaluate(() => { location.hash = "#/backups"; });
  await heading(alex, "Backups").waitFor();
  await alex.getByText("Admin").first().waitFor();
  assert.equal(await alex.getByText("Google Drive").count(), 0);
}, { serve });

scenario("Ohne Backups auf dem Server erklärt die Seite, was zuerst fehlt", async ({ open, server }) => {
  const page = await open();
  await setUp(page, server);
  await page.evaluate(() => { location.hash = "#/backups"; });
  await page.getByText("Auf dem Server sind noch keine Backups eingerichtet.").waitFor();
}, { serve: serveApp });

scenario("Backups nur in Google Drive lassen nichts auf dem Server liegen", async ({ open, server }) => {
  const page = await open();
  await setUp(page, server);
  // Ohne Verbindung gibt es keine Backups, darum führt der Hinweis zur Einrichtung.
  await page.getByText("Es gibt keine Backups.").click();
  await page.getByRole("link", { name: "Zu den Backups" }).click();
  await page.getByText("Der Server legt seine Backups nur in Google Drive ab.").waitFor();
  assert.equal(await page.getByText("Auf dem Server", { exact: true }).count(), 0);
  await assertFitsPhone(page);

  const before = new Set(google.files.keys());
  await button(page, "Eintragen").click();
  await page.getByLabel("Client-ID").fill("beispiel.apps.googleusercontent.com");
  await page.getByLabel("Client-Secret").fill("ein-geheimnis");
  await button(page, "Speichern").click();
  await page.getByRole("link", { name: "Mit Google verbinden" }).click();
  await page.getByRole("link", { name: "Zulassen" }).click();
  await page.getByText("Das Hochladen läuft von selbst.").waitFor();
  const added = () => [...google.files.keys()].filter((id) => !before.has(id));
  assert.equal(added().length, 1);
  await assertFitsPhone(page);
  await picture(page, "nur-drive-handy");
  await page.getByText("Es gibt keine Backups.").waitFor({ state: "detached" });

  await button(page, "Jetzt sichern").click();
  for (let attempt = 0; attempt < 100 && added().length < 2; attempt++) await page.waitForTimeout(100);
  assert.equal(added().length, 2);
  await page.getByText("Das Hochladen läuft von selbst.").waitFor();

  // Alles nach dem Backup ist nach dem Einspielen wieder weg.
  await createAccount(page, "Zu spät");
  await server.halt();
  const newest = google.files.get(added().at(-1));
  assert.ok((await server.run("restore")).includes(newest));
  assert.ok((await server.run("restore", newest)).includes("aus Google Drive"));
  await server.restart();
  await page.reload();
  await button(page, "Neu anmelden").click();
  await signIn(page, "Kim");
  await page.getByText("Alles ist auf dem Server").waitFor();
  await page.getByRole("link", { name: "Personen" }).click();
  await page.getByRole("link", { name: "Backups", exact: true }).waitFor();
  assert.equal(await page.getByText("Zu spät").count(), 0);
  await page.getByRole("link", { name: "Backups", exact: true }).click();
  await page.getByText("Der Server lädt nichts hoch.").waitFor();

  // Der Zugang aus dem Backup gehört vermutlich noch einem anderen Server.
  const revoked = google.revoked;
  await button(page, "Trennen").click();
  await page.getByText("Neue Backups gibt es erst wieder").waitFor();
  await page.getByText("Andere Server laden weiter hoch.").waitFor();
  assert.equal(await page.getByText("Das trifft auch andere Server.").count(), 0);
  await picture(page, "trennen-nach-wiederherstellen-handy");
  await button(page.getByRole("dialog"), "Trennen").click();
  await page.getByText("Nicht verbunden").waitFor();
  await page.waitForTimeout(500);
  assert.equal(google.revoked, revoked);
}, { serve: () => serveApp({ settings: { EP_BACKUP_KEY: key, EP_GOOGLE_TEST_ADDRESS: google.url } }), viewport: PHONE, ...(SCREENSHOTS && { deviceScaleFactor: 2 }) });
