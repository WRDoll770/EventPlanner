// Klicktests für den Hinweis auf fehlende oder gescheiterte Backups.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdir, mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after } from "node:test";
import { fileURLToPath } from "node:url";

import { SERVER, assertFitsPhone, button, createAccount, createProject, heading, scenario, serveApp, setUp, signIn } from "./browser.mjs";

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

for (const [device, viewport] of [["Rechner", { width: 1280, height: 800 }], ["Handy", { width: 360, height: 740 }]]) {
  scenario(`Der Hinweis zu Backups verschiebt nichts, wenn er spät kommt (${device})`, async ({ open, context, server }) => {
    const page = await open();
    await setUp(page, server);
    await page.getByText("Es gibt keine Backups.").waitFor();
    let letGo;
    const held = new Promise((resolve) => { letGo = resolve; });
    // Nach dem Neuladen fragt der Service Worker. Den erreicht nur der ganze Browser.
    await context.route("**/api/backups", async (route) => {
      await held;
      await route.continue();
    });
    await page.reload();
    const create = button(page, "Neues Projekt");
    await create.waitFor();
    await page.getByText("Verbindet sich").waitFor();
    assert.equal(await page.getByText("Es gibt keine Backups.").count(), 0);
    // Auf dem Handy steht das Menü darüber, und dessen Höhe ändert sich mit „Verbunden“.
    const place = async () => {
      const menu = viewport.width < 900 ? await page.locator(".side").boundingBox() : { y: 0, height: 0 };
      const { x, y } = await create.boundingBox();
      return { x, y: Math.round(y - menu.y - menu.height) };
    };
    const before = await place();
    letGo();
    const hint = page.getByText("Es gibt keine Backups.");
    await hint.waitFor();
    assert.deepEqual(await place(), before);
    const { y, height } = await hint.boundingBox();
    assert.ok(y > 0 && y + height <= viewport.height, `Hinweis bei ${y}`);
    // Auf der nächsten Seite steht er oben und verdeckt nichts mehr.
    await createProject(page, { name: "Winterklang" });
    const title = await heading(page, "Winterklang").boundingBox();
    await hint.waitFor();
    assert.ok((await hint.boundingBox()).y < title.y);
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
