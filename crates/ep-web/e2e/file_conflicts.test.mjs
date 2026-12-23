// Klicktests für Konflikte an Dateien mit dem echten Server. Wann gefragt wird,
// prüfen die Tests in `ep-core`.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { assertFitsPhone, button, createAccount, createProject, grant, heading, nav, openProject, openVersionChoice, scenario, serveApp, setUp, signIn } from "./browser.mjs";
import { clip, longClip, pdf, png } from "./media.mjs";
import { zip } from "./mvr.mjs";

const allSent = (page) => page.getByText("Alles ist auf dem Server").waitFor();
const entry = (page, name) => page.locator("main .rows > li").filter({ has: page.getByText(name, { exact: true }) });
const MEGABYTE = 1024 * 1024;
const file = (name, content) => ({ name, mimeType: "application/octet-stream", buffer: Buffer.from(content) });
const pick = (page, files) =>
  page.locator('input[type=file][aria-label="Dateien hochladen"]').setInputFiles(files);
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
      const old = await entry(page, one.name).innerText();
      await (await openVersionChoice(page, one.name)).setFiles(file(one.name, one[whose]));
      await page.waitForFunction(
        ([name, old]) => [...document.querySelectorAll("main .rows > li")].some((row) => row.innerText.includes(name) && row.innerText !== old),
        [one.name, old],
      );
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

const scene = (address) => `<Scene>\n  <Address>${address}</Address>\n</Scene>\n`;
const entries = (page) => page.getByRole("list", { name: "Einträge im Archiv" }).getByRole("listitem");
const KIM_SHOW = {
  "scene.xml": scene(12),
  "plan.txt": "gleich",
  "logo.png": "\x89PNG\r\n\x1a\n Kim",
  "nur-kim.txt": "Nebel\n",
  "profil.gdtf": zip({ "description.xml": scene(1), "leer.txt": "" }),
};
const ALEX_SHOW = {
  ...KIM_SHOW,
  "scene.xml": scene(24),
  "logo.png": "\x89PNG\r\n\x1a\n Alex",
  "profil.gdtf": zip({ "description.xml": scene(2), "leer.txt": "" }),
};
delete ALEX_SHOW["nur-kim.txt"];

scenario("Archive: geänderte Einträge finden, vergleichen und einzeln herunterladen", async (tools) => {
  const { kim } = await start(tools, [{ name: "Show.mvr", kim: zip(KIM_SHOW), alex: zip(ALEX_SHOW) }]);
  await compare(kim, "Show.mvr");
  await kim.getByText("4 Einträge sind verschieden.").waitFor();
  assert.equal(await entries(kim).count(), 4);
  await entries(kim).filter({ hasText: "nur-kim.txt" }).getByText("Nur rechts").waitFor();
  await button(kim, "1 gleichen Eintrag zeigen").click();
  await entries(kim).filter({ hasText: "plan.txt" }).getByText("Gleich").waitFor();

  await kim.getByRole("button", { name: /^scene\.xml/ }).click();
  await differences(kim).locator("del").getByText("24").waitFor();
  await differences(kim).locator("ins").getByText("12").waitFor();
  const saved = await download(kim, button(kim, "Links herunterladen"));
  assert.match(saved.name, /^scene \(Alex, .*\)\.xml$/);
  assert.equal(saved.content, scene(24));
  await button(kim, "Zurück zur Liste").click();

  await kim.getByRole("button", { name: /^logo\.png/ }).click();
  await differences(kim).getByText(/^Das lässt sich hier nicht zeigen\./).nth(1).waitFor();
  await button(kim, "Zurück zur Liste").click();
  await kim.getByRole("button", { name: /^nur-kim\.txt/ }).click();
  await differences(kim).getByText("Nebel").waitFor();
  assert.equal(await button(kim, "Links herunterladen").count(), 0);
  await button(kim, "Zurück zur Liste").click();

  // Ein Geräteprofil im Archiv ist selbst wieder ein Archiv.
  await kim.getByRole("button", { name: /^profil\.gdtf/ }).click();
  await kim.getByRole("button", { name: /^description\.xml/ }).click();
  await differences(kim).locator("del").getByText("2", { exact: true }).waitFor();
  await kim.getByRole("link", { name: "Schließen" }).click();
  await question(kim, "Show.mvr").waitFor();
}, { serve: serveApp });

scenario("Archive: Die Seite bleibt beim Entpacken bedienbar und nennt Grenzen", async (tools) => {
  // Gleicher Inhalt, anders gepackt. So muss wirklich alles entpackt werden.
  const long = Buffer.alloc(80 * MEGABYTE, "Licht ");
  const parts = { "a.bin": long, "b.bin": long, "c.bin": long };
  const huge = Buffer.alloc(101 * MEGABYTE);
  const { kim } = await start(tools, [
    { name: "Lang.zip", kim: zip(parts, 1), alex: zip(parts, 6) },
    { name: "Riesig.zip", kim: zip({ "x.bin": huge }, 1), alex: zip({ "x.bin": huge }, 6) },
  ]);
  await kim.evaluate(() => {
    window.longest = 0;
    let last = performance.now();
    setInterval(() => {
      const now = performance.now();
      window.longest = Math.max(window.longest, now - last);
      last = now;
    }, 10);
  });
  await compare(kim, "Lang.zip");
  await differences(kim).getByText("Vergleicht die Archive …").waitFor();
  await kim.getByRole("link", { name: "Schließen" }).click();
  await question(kim, "Lang.zip").waitFor();
  await compare(kim, "Lang.zip");
  await differences(kim).getByText(/^In den Archiven steht dasselbe\./).waitFor({ timeout: 60_000 });
  const longest = await kim.evaluate(() => window.longest);
  assert.ok(longest < 1000, `Die Seite stand ${longest} ms still.`);

  await kim.getByRole("link", { name: "Schließen" }).click();
  await compare(kim, "Riesig.zip");
  await differences(kim).getByText(/^„x\.bin“ im Archiv ist zu groß\. Möglich sind bis zu 100 MB\./).waitFor({ timeout: 60_000 });
  await downloadVersion(kim, "Alex");
}, { serve: serveApp });

/** Ein Ton als WAV-Datei. */
function wav(seconds, frequency) {
  const rate = 8000;
  const samples = Buffer.from(Array.from({ length: seconds * rate }, (_, at) =>
    128 + Math.round(60 * Math.sin((2 * Math.PI * frequency * at) / rate))));
  const header = Buffer.alloc(44);
  header.write("RIFF", 0);
  header.writeUInt32LE(36 + samples.length, 4);
  header.write("WAVEfmt ", 8);
  header.writeUInt32LE(16, 16);
  header.writeUInt16LE(1, 20); // ohne Komprimierung
  header.writeUInt16LE(1, 22); // ein Kanal
  header.writeUInt32LE(rate, 24);
  header.writeUInt32LE(rate, 28);
  header.writeUInt16LE(1, 32);
  header.writeUInt16LE(8, 34);
  header.write("data", 36);
  header.writeUInt32LE(samples.length, 40);
  return Buffer.concat([header, samples]);
}

/** Was die beiden Seiten gerade tun, links zuerst. */
const playing = (page) =>
  differences(page).locator("audio, video").evaluateAll((all) =>
    all.map(({ currentTime, duration, muted, paused }) => ({ currentTime, duration, muted, paused })));

async function until(page, isReached) {
  for (let attempt = 0; attempt < 100; attempt++) {
    const sides = await playing(page);
    if (isReached(sides)) return sides;
    await page.waitForTimeout(50);
  }
  assert.fail(`Stattdessen: ${JSON.stringify(await playing(page))}`);
}

scenario("Ton: gemeinsam abspielen, umschalten und springen", async (tools) => {
  const { kim } = await start(tools, [
    { name: "Einlass.wav", kim: wav(3, 440), alex: wav(6, 660) },
    { name: "Pause.mp3", kim: "kein Ton", alex: "auch keiner" },
  ]);
  const answers = [];
  kim.on("response", (one) => one.url().includes("api/files/content") && answers.push(one));
  await compare(kim, "Einlass.wav");
  const area = differences(kim);
  await area.getByText("Dauer 0:06").waitFor();
  await area.getByText("Dauer 0:03").waitFor();
  await area.getByText("0:00 von 0:06").waitFor();
  // Der Browser holt Teile, und nichts beginnt von selbst.
  assert.ok(answers.length > 0 && answers.every((one) => one.status() === 206));
  assert.ok((await playing(kim)).every((side) => side.paused && side.currentTime === 0));

  // Alles geht mit der Tastatur.
  await button(area, "Abspielen").focus();
  await kim.keyboard.press("Space");
  let sides = await until(kim, (all) => all.every((side) => side.currentTime > 0.5));
  assert.deepEqual(sides.map((side) => side.muted), [false, true]);
  assert.ok(Math.abs(sides[0].currentTime - sides[1].currentTime) < 0.4, JSON.stringify(sides));
  await area.getByRole("radio", { name: "Links" }).focus();
  await kim.keyboard.press("ArrowRight");
  await until(kim, (all) => all[0].muted && !all[1].muted);
  await button(area, "Anhalten").click();
  await until(kim, (all) => all.every((side) => side.paused));

  // Hinter dem Ende der kürzeren läuft nur die längere weiter.
  const slider = area.getByRole("slider", { name: "Stelle" });
  await slider.fill("4.5");
  sides = await until(kim, (all) => all[0].currentTime === 4.5);
  assert.equal(sides[1].currentTime, sides[1].duration);
  await button(area, "Abspielen").click();
  await until(kim, ([long, short]) => long.currentTime > 4.7 && short.currentTime === short.duration);
  await button(area, "Abspielen").waitFor();
  // Am Ende beginnt es wieder vorn, auf beiden Seiten.
  await button(area, "Abspielen").click();
  await until(kim, (all) => all.every((side) => !side.paused && side.currentTime > 0 && side.currentTime < 2));

  // Beim Schließen ist Schluss.
  await area.locator("audio").evaluateAll((all) => (window.players = all));
  await kim.getByRole("link", { name: "Schließen" }).click();
  await question(kim, "Einlass.wav").waitFor();
  assert.ok(await kim.evaluate(() => window.players.every((one) => one.paused && !one.hasAttribute("src"))));

  await compare(kim, "Pause.mp3");
  await area.getByText(/^Das lässt sich hier nicht abspielen\./).nth(1).waitFor();
  assert.equal(await button(area, "Abspielen").count(), 0);
  await version(kim, "Alex").getByText("11 Bytes").waitFor();
  assert.equal((await downloadVersion(kim, "Alex")).content, "auch keiner");
}, { serve: serveApp });

scenario("Video: am Handy, mit einer beschädigten Fassung und im Archiv", async (tools) => {
  const [short, long] = [clip.buffer, longClip.buffer];
  const { kim } = await start(tools, [
    { name: "Intro.webm", kim: long, alex: short },
    { name: "Outro.webm", kim: long, alex: "kaputt" },
    { name: "Show.zip", kim: zip({ "clips/intro.webm": long }), alex: zip({ "clips/intro.webm": short }) },
  ]);
  await compare(kim, "Intro.webm");
  const area = differences(kim);
  await area.getByText("Dauer 0:02").waitFor();
  await area.getByText("Dauer 0:04").waitFor();
  await assertFitsPhone(kim);
  await button(area, "Abspielen").click();
  // Die linke ist früher zu Ende, die rechte läuft allein weiter.
  await until(kim, ([left, right]) => left.currentTime === left.duration && !right.paused);
  await button(area, "Abspielen").waitFor();
  await area.getByText("0:04 von 0:04").waitFor();

  await kim.getByRole("link", { name: "Schließen" }).click();
  await compare(kim, "Outro.webm");
  await area.getByText(/^Das lässt sich hier nicht abspielen\./).waitFor();
  await button(area, "Noch einmal versuchen").waitFor();
  await button(area, "Abspielen").click();
  // Zu hören ist die Seite, die geht.
  await until(kim, ([, right]) => right.currentTime > 0.3 && !right.muted);

  await kim.getByRole("link", { name: "Schließen" }).click();
  await compare(kim, "Show.zip");
  await kim.getByRole("button", { name: /^clips\/intro\.webm/ }).click();
  await area.getByText("Dauer 0:02").waitFor();
  await button(area, "Abspielen").click();
  await until(kim, (all) => all.length === 2 && all.every((side) => side.currentTime > 0.3));
}, { serve: serveApp, viewport: { width: 390, height: 844 } });

/** Die Rahmen links und rechts, mit dem, was darin zu sehen ist. */
const frames = (page) => differences(page).locator(".shown-file");
const scrolls = (page) => frames(page).evaluateAll((all) => all.map(({ scrollLeft, scrollTop }) => [scrollLeft, scrollTop]));

async function untilScrolled(page, isReached) {
  for (let attempt = 0; attempt < 100; attempt++) {
    const found = await scrolls(page);
    if (isReached(found)) return found;
    await page.waitForTimeout(50);
  }
  assert.fail(`Stattdessen: ${JSON.stringify(await scrolls(page))}`);
}

const SVG = (color) =>
  `<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40"><script>window.top.ranAway = true</script>` +
  `<rect width="80" height="40" fill="${color}" onload="window.top.ranAway = true"/></svg>`;

scenario("Bilder: gemeinsam vergrößern und verschieben", async (tools) => {
  const { kim } = await start(tools, [
    { name: "Bühne.png", kim: png(1200, 600, [200, 40, 40]), alex: png(600, 400, [40, 40, 200]) },
    { name: "Logo.svg", kim: SVG("red"), alex: SVG("blue") },
    { name: "Foto.jpg", kim: png(30, 20, [40, 200, 40]), alex: "kein Bild" },
    { name: "Riesig.png", kim: png(12_000, 9_000, [0, 0, 0]), alex: png(10, 10, [0, 0, 0]) },
  ]);
  const area = differences(kim);
  for (const colorScheme of ["light", "dark"]) {
    await kim.emulateMedia({ colorScheme });
    await compare(kim, "Bühne.png");
    await area.getByText("600 × 400 Bildpunkte").waitFor();
    await area.getByText("1200 × 600 Bildpunkte").waitFor();
    await area.getByText("100 %").waitFor();
    assert.deepEqual(await scrolls(kim), [[0, 0], [0, 0]]);
    for (const size of ["150 %", "200 %", "300 %"]) {
      await button(area, "Größer").click();
      await area.getByText(size).waitFor();
    }
    // Beim Vergrößern bleibt die Mitte in der Mitte, auf beiden Seiten.
    await untilScrolled(kim, (all) => all.every(([left]) => left > 100));

    const box = await frames(kim).first().boundingBox();
    await kim.mouse.move(box.x + 200, box.y + 100);
    await kim.mouse.down();
    await kim.mouse.move(box.x + 100, box.y + 70, { steps: 4 });
    await kim.mouse.up();
    const [left, right] = await untilScrolled(kim, ([one, two]) => Math.abs(one[0] - two[0]) <= 2 && one[1] > 0 && two[1] > 0);
    // Mit der Tastatur geht es von der anderen Seite aus.
    await frames(kim).nth(1).focus();
    await kim.keyboard.press("ArrowRight");
    await untilScrolled(kim, ([one, two]) => one[0] > left[0] && two[0] > right[0]);
    await kim.getByRole("link", { name: "Schließen" }).click();
  }

  await compare(kim, "Logo.svg");
  await area.getByText("80 × 40 Bildpunkte").nth(1).waitFor();
  // Mit eigener Adresse bekäme ein Skript darin die Rechte der Website.
  assert.ok((await area.locator("img").evaluateAll((all) => all.map((one) => one.src))).every((src) => src.startsWith("data:")));
  assert.equal(await kim.evaluate(() => window.ranAway), undefined);
  await kim.getByRole("link", { name: "Schließen" }).click();

  await compare(kim, "Foto.jpg");
  await area.getByText(/^Das lässt sich hier nicht zeigen\./).waitFor();
  await area.getByText("30 × 20 Bildpunkte").waitFor();
  await version(kim, "Alex").getByText("9 Bytes").waitFor();
  assert.equal((await downloadVersion(kim, "Alex")).content, "kein Bild");
  await kim.getByRole("link", { name: "Schließen" }).click();

  await compare(kim, "Riesig.png");
  await area.getByText(/^Das Bild hat zu viele Bildpunkte/).waitFor();
  await area.getByText("10 × 10 Bildpunkte").waitFor();
}, { serve: serveApp });

scenario("PDF: gemeinsam blättern, auch am Handy und im Archiv", async (tools) => {
  const [long, short] = [pdf("1 0 0", "0 1 0", "0 0 1", "1 1 0"), pdf("1 0 0", "0 0 1")];
  const { kim } = await start(tools, [
    { name: "Plan.pdf", kim: long, alex: short },
    { name: "Kaputt.pdf", kim: short, alex: "%PDF-1.7 und dann nichts" },
    { name: "Pläne.zip", kim: zip({ "plan.pdf": long }), alex: zip({ "plan.pdf": short }) },
  ]);
  const area = differences(kim);
  /** Welche Seite in jedem Rahmen oben steht. */
  const tops = () => frames(kim).evaluateAll((all) => all.map((frame) => {
    const top = frame.getBoundingClientRect().top;
    const sheets = [...frame.querySelectorAll(".sheet")];
    return 1 + sheets.findIndex((sheet) => sheet.getBoundingClientRect().bottom > top + 2);
  }));
  const untilTops = async (expected) => {
    for (let attempt = 0; attempt < 100; attempt++) {
      if (JSON.stringify(await tops()) === JSON.stringify(expected)) return;
      await kim.waitForTimeout(50);
    }
    assert.deepEqual(await tops(), expected);
  };
  await compare(kim, "Plan.pdf");
  await area.getByText("2 Seiten").waitFor();
  await area.getByText("4 Seiten").waitFor();
  await area.getByText("von 4").waitFor();
  await assertFitsPhone(kim);
  const page = area.getByRole("spinbutton", { name: "Seite" });
  // Vergrößert, damit jede Seite höher ist als der Rahmen.
  for (let step = 0; step < 4; step++) await button(area, "Größer").click();
  await button(area, "Nächste").click();
  await untilTops([2, 2]);
  assert.equal(await page.inputValue(), "2");
  await page.fill("4");
  await page.press("Enter");
  // Links gibt es nur zwei Seiten, dort bleibt die letzte stehen.
  await untilTops([2, 4]);
  assert.ok(await button(area, "Nächste").isDisabled());
  await page.fill("99");
  await page.press("Enter");
  assert.equal(await page.inputValue(), "4");
  // Beim Scrollen zählt die Seite mit.
  await frames(kim).nth(1).evaluate((frame) => (frame.scrollTop = 0));
  await untilTops([1, 1]);
  assert.equal(await page.inputValue(), "1");
  assert.ok(await button(area, "Vorige").isDisabled());
  await kim.getByRole("link", { name: "Schließen" }).click();

  await compare(kim, "Kaputt.pdf");
  await area.getByText(/Lade dieses PDF herunter, um es zu prüfen\./).waitFor();
  await area.getByText("2 Seiten").waitFor();
  await kim.getByRole("link", { name: "Schließen" }).click();

  await compare(kim, "Pläne.zip");
  await kim.getByRole("button", { name: /^plan\.pdf/ }).click();
  await area.getByText("4 Seiten").waitFor();
  await area.getByRole("img", { name: "Seite 1 von 4" }).locator("canvas").waitFor();
}, { serve: serveApp, viewport: { width: 390, height: 844 } });

scenario("Am Handy stehen die Fassungen untereinander", async (tools) => {
  const long = `Farbe ${"sehr".repeat(60)} blau\n`;
  const { kim } = await start(tools, [{ name: "Ein sehr langer Name für einen Patch.txt", kim: long, alex: ALEX }]);
  await compare(kim, "Ein sehr langer Name für einen Patch.txt");
  await differences(kim).getByText("Nebel an").first().waitFor();
  const [first, second] = await Promise.all(["Alex", "dir"].map((name) => version(kim, name).boundingBox()));
  assert.equal(first.x, second.x);
  await assertFitsPhone(kim);
}, { serve: serveApp, viewport: { width: 390, height: 844 } });
