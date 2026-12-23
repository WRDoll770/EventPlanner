// Klicktests für Konflikte an Dateien mit dem echten Server. Wann gefragt wird,
// prüfen die Tests in `ep-core`.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { assertFitsPhone, button, createAccount, createProject, grant, heading, nav, openProject, scenario, serveApp, setUp, signIn } from "./browser.mjs";

const allSent = (page) => page.getByText("Alles ist auf dem Server").waitFor();
const entry = (page, name) => page.locator("main .rows > li").filter({ has: page.getByText(name, { exact: true }) });
const file = (name, content) => ({ name, mimeType: "application/octet-stream", buffer: Buffer.from(content) });
const pick = (page, files, name = "Dateien hochladen") =>
  page.locator(`input[type=file][aria-label="${name}"]`).setInputFiles(files);
const version = (page, person) => page.getByRole("region", { name: `Fassung von ${person},` });
const differences = (page) => page.getByRole("region", { name: "Unterschiede" });
const question = (page, name) => page.getByRole("region", { name, exact: true });

const channels = (from, to) => Array.from({ length: to - from }, (_, at) => `Kanal ${from + at}\n`).join("");
const patch = (color, end = "") => `${channels(1, 40)}Farbe ${color}\n${channels(41, 60)}${end}`;
const KIM = patch("blau");
const ALEX = patch("grün", "Nebel an\n");

async function openFiles(page) {
  await openProject(page, "Stadtfest");
  await page.getByRole("navigation", { name: "Bereiche des Projekts" }).getByRole("link", { name: "Dateien" }).click();
  await page.getByRole("heading", { level: 2, name: "Dateien", exact: true }).waitFor();
}

/**
 * Hält den Abgleich eines Browsers auf Wunsch an. Eine neue Fassung braucht eine
 * Verbindung, zwei gleichzeitige entstehen also nur, solange beide noch nichts
 * voneinander gehört haben.
 */
async function pausable(context) {
  const waiting = [];
  let isPaused = false;
  const pass = (send) => (isPaused ? waiting.push(send) : send());
  await context.routeWebSocket(/api\/sync/, (page) => {
    const server = page.connectToServer();
    page.onMessage((message) => pass(() => server.send(message)));
    server.onMessage((message) => pass(() => page.send(message)));
  });
  return {
    pause: () => (isPaused = true),
    resume: () => {
      isPaused = false;
      for (const send of waiting.splice(0)) send();
    },
  };
}

/** Kim (Admin) und Alex haben gleichzeitig neue Fassungen hochgeladen, Kim zuletzt. */
async function start({ open, context, server, anotherBrowser }, files) {
  const other = await anotherBrowser();
  const syncs = [await pausable(context), await pausable(other.context)];
  const kim = await open();
  await setUp(kim, server);
  await createProject(kim, { name: "Stadtfest" });
  await createAccount(kim, "Alex");
  for (const permission of ["write_files", "view_all_files"]) await grant(kim, "Alex", permission);
  await openFiles(kim);
  await pick(kim, files.map(({ name }) => file(name, "Farbe rot\n")));
  const alex = await other.open();
  await signIn(alex, "Alex");
  await openFiles(alex);
  for (const { name } of files) await entry(alex, name).waitFor();
  await allSent(kim);
  await allSent(alex);

  for (const sync of syncs) sync.pause();
  for (const [page, whose] of [[alex, "alex"], [kim, "kim"]]) {
    for (const one of files) {
      const size = `${Buffer.byteLength(one[whose])} Bytes`;
      await pick(page, file(one.name, one[whose]), `Neue Fassung: ${one.name}`);
      await entry(page, one.name).getByText(size).waitFor();
    }
  }
  for (const sync of syncs) sync.resume();
  for (const page of [kim, alex]) {
    await page.getByRole("link", { name: `Konflikte (${files.length})` }).click();
    await heading(page, "Konflikte").waitFor();
  }
  return { kim, alex, alexContext: other.context };
}

const compare = async (page, name) => {
  await question(page, name).getByRole("link", { name: "Fassungen vergleichen" }).click();
  await heading(page, name).waitFor();
};

async function download(page, link) {
  const [started] = await Promise.all([page.waitForEvent("download"), link.click()]);
  return { name: started.suggestedFilename(), content: await readFile(await started.path(), "utf8") };
}

const downloadVersion = (page, person) =>
  download(page, version(page, person).getByRole("link", { name: /^Herunterladen/ }));

scenario("Fassungen vergleichen, herunterladen und offen lassen, dann eine behalten", async (tools) => {
  const { kim, alex } = await start(tools, [{ name: "Patch.txt", kim: KIM, alex: ALEX }]);

  await compare(kim, "Patch.txt");
  await version(kim, "dir").getByText("Gilt vorläufig").waitFor();
  await version(kim, "Alex").getByText(`${Buffer.byteLength(ALEX)} Bytes`).waitFor();
  assert.equal(await version(kim, "Alex").getByText("Gilt vorläufig").count(), 0);
  for (const text of ["Farbe grün", "Farbe blau", "Nebel an"]) {
    await differences(kim).getByText(text).first().waitFor();
  }
  // Gleiches weit weg von einer Änderung ist eingeklappt.
  assert.equal(await differences(kim).getByText("Kanal 10", { exact: true }).count(), 0);

  // Den Stand des Chats schickt die Seite von selbst, das gehört nicht hierher.
  const isOwn = (request) => request.method() !== "GET" && !request.url().endsWith("/api/chat/state");
  const sent = [];
  kim.on("request", (request) => isOwn(request) && sent.push(request.url()));
  const [mine, other] = [await downloadVersion(kim, "dir"), await downloadVersion(kim, "Alex")];
  assert.equal(mine.content, KIM);
  assert.equal(other.content, ALEX);
  assert.match(other.name, /^Patch \(Alex, \d{4}-\d\d-\d\d \d\d\.\d\d\.\d\d\)\.txt$/);
  await kim.getByRole("link", { name: "Schließen" }).click();
  await heading(kim, "Konflikte").waitFor();
  await question(kim, "Patch.txt").waitFor();
  await kim.getByRole("link", { name: "Konflikte (1)" }).waitFor();
  assert.deepEqual(sent, []);

  // Wer nicht entscheiden darf, sieht alles, aber keine Knöpfe dafür.
  await compare(alex, "Patch.txt");
  await alex.getByText("Entscheiden kann, wer das Recht „Konflikte entscheiden“ hat.").waitFor();
  await version(alex, "Kim").waitFor();
  assert.equal(await alex.getByRole("button", { name: /behalten/ }).count(), 0);

  await compare(kim, "Patch.txt");
  await version(kim, "Alex").getByRole("button", { name: /^Diese behalten/ }).click();
  await heading(kim, "Konflikte").waitFor();
  await question(kim, "Patch.txt").waitFor({ state: "detached" });
  await heading(alex, "Hier ist nichts mehr zu entscheiden").waitFor();
  await alex.getByText(/Entschieden von: Kim/).waitFor();
  await nav(alex, "Projekte");
  await openFiles(alex);
  const kept = await download(alex, alex.getByRole("link", { name: "Herunterladen: Patch.txt" }));
  assert.equal(kept.content, ALEX);
}, { serve: serveApp, timezoneId: "Europe/Berlin" });

scenario("Beide behalten: Die andere Fassung wird eine eigene Datei", async (tools) => {
  const { kim, alex } = await start(tools, [{ name: "Patch.txt", kim: KIM, alex: ALEX }]);
  await compare(kim, "Patch.txt");
  await button(kim, "Beide behalten").click();
  await heading(kim, "Konflikte").waitFor();
  await question(kim, "Patch.txt").waitFor({ state: "detached" });

  await nav(alex, "Projekte");
  await openFiles(alex);
  const copy = /^Herunterladen: Patch \(Alex, .*\)\.txt$/;
  assert.equal((await download(alex, alex.getByRole("link", { name: copy }))).content, ALEX);
  const kept = await download(alex, alex.getByRole("link", { name: "Herunterladen: Patch.txt" }));
  assert.equal(kept.content, KIM);
  assert.equal(await alex.locator("main .rows > li").count(), 2);
}, { serve: serveApp });

scenario("Hat inzwischen jemand anderes entschieden, bleibt es dabei", async (tools) => {
  const { kim, alex } = await start(tools, [{ name: "Patch.txt", kim: KIM, alex: ALEX }]);
  await grant(kim, "Alex", "resolve_conflicts");
  await alex.reload();
  await heading(alex, "Konflikte").waitFor();
  await compare(kim, "Patch.txt");
  await compare(alex, "Patch.txt");
  await button(alex, "Beide behalten").waitFor();
  await version(kim, "Alex").getByRole("button", { name: /^Diese behalten/ }).click();
  await heading(alex, "Hier ist nichts mehr zu entscheiden").waitFor();
  assert.equal(await alex.getByRole("button", { name: /behalten/ }).count(), 0);
  await nav(alex, "Projekte");
  await openFiles(alex);
  await entry(alex, "Patch.txt").waitFor();
  assert.equal(await alex.locator("main .rows > li").count(), 1);
}, { serve: serveApp });

scenario("Fehlt ein Recht, steht dabei welches", async (tools) => {
  const { kim, alex } = await start(tools, [
    { name: "Patch.txt", kim: KIM, alex: ALEX },
    { name: "Patch.abc", kim: KIM, alex: ALEX },
  ]);
  await grant(kim, "Alex", "resolve_conflicts");
  for (const right of ["write_files", "download_files"]) await grant(kim, "Alex", right, false);
  await alex.reload();
  await compare(alex, "Patch.abc");
  await differences(alex).getByText(/^Zum Vergleichen dieser Art von Datei fehlt dir das Recht „Dateien herunterladen“\./).waitFor();
  await alex.getByRole("link", { name: "Schließen" }).click();
  // Texte zeigt die App selbst, dafür genügt es, sie zu lesen.
  await compare(alex, "Patch.txt");
  await differences(alex).getByText("Farbe blau").first().waitFor();
  await alex.getByText(/Dafür fehlt dir das Recht „Dateien schreiben“\./).waitFor();
  assert.ok(await button(alex, "Beide behalten").isDisabled());
  assert.equal(await alex.getByRole("link", { name: /^Herunterladen/ }).count(), 0);

  // Zwischen den Fassungen wählen legt nichts Neues an und geht deshalb weiter.
  await version(alex, "dir").getByRole("button", { name: /^Diese behalten/ }).click();
  await heading(alex, "Konflikte").waitFor();
  await question(alex, "Patch.txt").waitFor({ state: "detached" });
  await question(kim, "Patch.txt").waitFor({ state: "detached" });
}, { serve: serveApp });

scenario("Andere Dateien und ohne Verbindung: Angaben ja, Vergleich nein", async (tools) => {
  const { kim, alex, alexContext } = await start(tools, [
    { name: "Patch.txt", kim: KIM, alex: ALEX },
    { name: "Show.bin", kim: "\0\x01\x02 Kim", alex: "\0\x01 Alex" },
  ]);
  await compare(kim, "Show.bin");
  await differences(kim).getByText(/^Diese Art von Datei lässt sich hier nicht nebeneinander zeigen\./).waitFor();
  await version(kim, "Alex").getByText("7 Bytes").waitFor();
  assert.equal((await downloadVersion(kim, "Alex")).content, "\0\x01 Alex");

  await alex.evaluate(() => navigator.serviceWorker.ready);
  await alexContext.setOffline(true);
  await tools.server.halt();
  await alex.getByText("Offline", { exact: true }).waitFor({ timeout: 40_000 });
  await compare(alex, "Patch.txt");
  await differences(alex).getByText(/^Der Inhalt ist hier nicht gespeichert\. Du bist offline\./).waitFor();
  await version(alex, "Kim").getByText(`${Buffer.byteLength(KIM)} Bytes`).waitFor();
  assert.equal(await version(alex, "Kim").getByRole("link", { name: /^Herunterladen/ }).count(), 0);
}, { serve: serveApp });

scenario("Am Handy stehen die Fassungen untereinander", async (tools) => {
  const long = `Farbe ${"sehr".repeat(60)} blau\n`;
  const { kim } = await start(tools, [{ name: "Ein sehr langer Name für einen Patch.txt", kim: long, alex: ALEX }]);
  await compare(kim, "Ein sehr langer Name für einen Patch.txt");
  await differences(kim).getByText("Nebel an").first().waitFor();
  const [first, second] = await Promise.all(["Alex", "dir"].map((name) => version(kim, name).boundingBox()));
  assert.equal(first.x, second.x);
  await assertFitsPhone(kim);
}, { serve: serveApp, viewport: { width: 390, height: 844 } });
