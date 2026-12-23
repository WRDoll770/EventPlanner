// Klicktests für den Hinweis auf fehlende oder gescheiterte Backups.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdir, mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after } from "node:test";
import { fileURLToPath } from "node:url";

import { SERVER, assertFitsPhone, button, createAccount, scenario, serveApp, setUp, signIn } from "./browser.mjs";

const folder = await mkdtemp(join(tmpdir(), "ep-web-backups-"));
after(() => rm(folder, { recursive: true }));
const target = join(folder, "laufwerk");
const key = execFileSync(fileURLToPath(SERVER), ["backup-key"], { encoding: "utf8" }).trim();

const report = (page) => page.evaluate(async () => {
  const answer = await fetch("api/backups");
  return { status: answer.status, text: await answer.text() };
});

scenario("Ohne eingerichtete Backups sehen nur Admins einen Hinweis", async ({ open, server, anotherBrowser }) => {
  const page = await open();
  await setUp(page, server);
  await page.getByText("Es gibt keine Backups.").click();
  await page.getByText("sind alle Daten weg").waitFor();
  await page.getByRole("link", { name: "Anleitung zu Backups öffnen" }).waitFor();
  await assertFitsPhone(page);

  await createAccount(page, "Alex");
  const alex = await (await anotherBrowser()).open();
  await signIn(alex, "Alex");
  await alex.getByText("Alles ist auf dem Server").waitFor();
  assert.equal(await alex.getByText("Es gibt keine Backups.").count(), 0);
  assert.equal((await report(alex)).status, 403);
}, { serve: serveApp, viewport: { width: 360, height: 740 } });

for (const [device, viewport] of [["Handy", { width: 360, height: 740 }], ["Computer", { width: 1280, height: 800 }]]) {
  scenario(`Ein später Hinweis zu den Backups verschiebt die Seite nicht: ${device}`, async ({ open, context, server }) => {
    await setUp(await open(), server);
    let release;
    const held = new Promise((resolve) => { release = resolve; });
    await context.route("**/api/backups", async (route) => {
      await held;
      await route.continue();
    });
    const page = await open();
    const create = button(page, "Neues Projekt");
    await create.waitFor();
    await page.evaluate(() => document.fonts.ready);
    const hint = page.getByText("Es gibt keine Backups.");
    assert.equal(await hint.count(), 0);
    const before = await create.boundingBox();

    release();
    await hint.waitFor();
    // Danach gleicht die Seite erst ab. Auch das darf nichts verschieben.
    await page.getByText("Alles ist auf dem Server").waitFor();
    assert.deepEqual(await create.boundingBox(), before);
    // So liest auch ein Screenreader ihn vor.
    await page.getByRole("status").filter({ has: hint }).waitFor();
    const { y, height } = await hint.boundingBox();
    assert.ok(y >= 0 && y + height <= viewport.height, "Der Hinweis ist ohne Scrollen zu sehen");
    await create.click();
    await page.getByRole("dialog").waitFor();
  }, { serve: serveApp, viewport });
}

scenario("Ein gescheitertes Backup zeigt den Grund, nach dem nächsten guten ist der Hinweis weg", async ({ open, server }) => {
  const page = await open();
  await setUp(page, server);
  await page.getByText("Das letzte Backup ist gescheitert.").click();
  await page.getByText("Den Ordner für Backups").waitFor();
  await page.getByText("Es gibt noch kein gutes Backup.").waitFor();
  assert.ok(!(await report(page)).text.includes(key));

  await mkdir(target);
  await server.halt();
  await server.restart();
  let answer;
  for (let attempt = 0; attempt < 100; attempt++) {
    answer = JSON.parse((await report(page)).text);
    if (answer.last_good_at) break;
    await page.waitForTimeout(100);
  }
  assert.equal(answer.failure, null);
  await page.reload();
  await page.getByText("Alles ist auf dem Server").waitFor();
  await page.getByText("Das letzte Backup ist gescheitert.").waitFor({ state: "detached" });
}, { serve: () => serveApp({ settings: { EP_BACKUP_KEY: key, EP_BACKUP_DIR: target } }) });
