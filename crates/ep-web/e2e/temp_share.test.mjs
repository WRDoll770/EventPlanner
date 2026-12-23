// Klicktests für „Kurz teilen“ mit dem echten Server.
import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import { once } from "node:events";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { get } from "node:http";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { assertFitsPhone, button, createAccount, grant, heading, nav, scenario, serveApp, serveBehindProxy, setUp, signIn, signOut } from "./browser.mjs";
import { clip, photo } from "./media.mjs";

const JSQR = createRequire(import.meta.url).resolve("jsqr");

const file = (name, size) => ({ name, mimeType: "application/octet-stream", buffer: randomBytes(size) });

/** Legt eine Datei auf die Festplatte, für große und für solche, die sich ändern sollen. */
async function onDisk(name, size, run) {
  const folder = await mkdtemp(join(tmpdir(), "ep-share-"));
  try {
    const path = join(folder, name);
    await writeFile(path, randomBytes(size));
    await run(path);
  } finally {
    await rm(folder, { recursive: true });
  }
}

const filesField = (page) => page.getByLabel("Dateien", { exact: true });
const card = (page, name) => page.getByRole("listitem").filter({ has: page.getByRole("heading", { level: 2, name }) });
const linkOn = (page, name) => card(page, name).locator("code").innerText();

async function share(page, files, { duration, password } = {}) {
  await nav(page, "Kurz teilen");
  await heading(page, "Kurz teilen").waitFor();
  await filesField(page).setInputFiles(files);
  if (duration) await page.getByLabel("Wie lange?").selectOption(duration);
  if (password) await page.getByLabel("Passwort, wenn du magst").fill(password);
  await button(page, "Teilen").click();
}

/** Der Abschnitt zu einem der beiden Codes. */
const way = (page, name, title) =>
  card(page, name).locator("section").filter({ has: page.getByRole("heading", { level: 3, name: title }) });

/** Liest den Code vom Bildschirm ab wie eine Kamera. */
async function scan(page, name, place = card(page, name)) {
  const picture = await place.getByRole("img", { name: "QR-Code mit dem Link" }).screenshot();
  // Nicht als Skript in der Seite, das ließe sie nicht zu.
  await page.evaluate(await readFile(JSQR, "utf8"));
  return page.evaluate(async (data) => {
    const image = new Image();
    image.src = `data:image/png;base64,${data}`;
    await image.decode();
    const canvas = new OffscreenCanvas(image.width, image.height).getContext("2d");
    canvas.drawImage(image, 0, 0);
    const { data: pixels, width, height } = canvas.getImageData(0, 0, image.width, image.height);
    return globalThis.jsQR(pixels, width, height)?.data;
  }, picture.toString("base64"));
}

async function load(page, index = 0) {
  const [download] = await Promise.all([
    page.waitForEvent("download"),
    page.getByRole("link", { name: "Laden" }).nth(index).click(),
  ]);
  return { name: download.suggestedFilename(), content: await readFile(await download.path()) };
}

const status = async (link) => (await fetch(link)).status;

scenario("Teilen, scannen, laden, beenden", async ({ open, server, anotherBrowser }) => {
  const page = await open();
  await setUp(page, server);
  // Größer als die Stücke, in denen der Browser die Prüfsumme rechnet.
  const plan = { ...file("Buehnenplan 1.bin", 0), buffer: Buffer.from(Uint8Array.from({ length: 5 * 1024 * 1024 + 3 }, (_, index) => (index * 7) % 251)) };
  await share(page, plan);
  await page.getByText("Lass diese Seite offen").waitFor();
  await card(page, plan.name).getByText(/^Gilt bis .* Uhr$/).waitFor();
  const link = await linkOn(page, plan.name);
  assert.ok(link.startsWith(`${server.url}s/`), link);
  assert.equal(await scan(page, plan.name), link);
  // Der andere Weg nennt seinen Grund.
  await page.getByText("weil du die Seite über eine lokale Adresse geöffnet hast").waitFor();

  // Es läuft auch auf anderen Seiten der App weiter.
  await nav(page, "Material");
  const guest = await (await anotherBrowser()).open(link.replace(server.url, ""));
  await heading(guest, "Kim teilt mit dir").waitFor();
  const loaded = await load(guest);
  assert.equal(loaded.name, plan.name);
  assert.ok(loaded.content.equals(plan.buffer));
  // Damit vergleicht die Desktop-App. Ausgerechnet mit einem anderen Programm.
  const checksum = await fetch(`${link}/0/checksum?start=0&length=${plan.buffer.length}`);
  assert.equal(await checksum.text(), "a14d25b829008f122d3dae4a8f642191861290c911a71d9a007492f6b0990be3");

  await nav(page, "Kurz teilen");
  await card(page, plan.name).getByText("Fertig geladen.").waitFor();
  await button(page, `Beenden: ${plan.name}`).click();
  await page.getByText("Beendet. Der Link gilt nicht mehr.").waitFor();
  await filesField(page).waitFor();
  assert.equal(await status(link), 404);
  assert.equal(await status(`${link}/0`), 404);
}, { serve: serveApp });

scenario("Bilder, Videos und Text sind auf der Seite gleich zu sehen", async ({ open, server, anotherBrowser }) => {
  const page = await open();
  await setUp(page, server);
  const list = { name: "Patch.csv", mimeType: "text/csv", buffer: Buffer.from("Gerät;Kanal\nFront 1;1\n") };
  await share(page, [photo, clip, list, file("Show.zip", 100)]);
  const link = await linkOn(page, "4 Dateien");

  const guest = await (await anotherBrowser()).open(link.replace(server.url, ""));
  await guest.waitForFunction(() => document.querySelector("img")?.naturalWidth === 320);
  await guest.waitForFunction(() => document.querySelector("video")?.readyState >= 2);
  await assertFitsPhone(guest);
  await guest.evaluate(() => document.querySelector("video").play());
  await guest.waitForFunction(() => document.querySelector("video").currentTime > 0.5);
  assert.equal(await guest.getByRole("link", { name: "Ansehen" }).count(), 1);
  // Für den Absender ist Ansehen noch kein Download.
  assert.equal(await card(page, "4 Dateien").getByText("Fertig geladen.").count(), 0);

  await guest.getByRole("link", { name: "Ansehen" }).click();
  await guest.getByText("Gerät;Kanal").waitFor();
  await guest.goBack();
  await guest.getByRole("link", { name: "Bühne.png groß zeigen" }).click();
  await guest.waitForFunction(() => document.images[0]?.naturalWidth === 320);
  await guest.goBack();
  assert.ok((await load(guest, 1)).content.equals(clip.buffer));
  await card(page, "4 Dateien").getByText("Fertig geladen.").waitFor();

  // Steht nur ein Text dort, ist er gleich zu lesen.
  await button(page, "Weitere Dateien teilen").click();
  await share(page, list);
  await guest.goto(await linkOn(page, "Patch.csv"));
  await guest.frameLocator("iframe").getByText("Gerät;Kanal").waitFor();
  await assertFitsPhone(guest);
}, { serve: serveApp, viewport: { width: 390, height: 844 } });

scenario("Mehrere Dateien mit Passwort, auch leere, und der Code im Dunkeln", async ({ open, server, anotherBrowser }) => {
  const page = await open();
  await setUp(page, server);
  await nav(page, "Kurz teilen");
  await button(page, "Teilen").click();
  await page.getByText("Bitte wähl mindestens eine Datei aus.").waitFor();
  const [first, empty] = [file("Ton.bin", 5000), file("Leer.txt", 0)];
  await share(page, [first, empty], { duration: "4 Stunden", password: "nur für euch" });
  const link = await linkOn(page, "2 Dateien");
  assert.equal(await scan(page, "2 Dateien"), link);

  const guest = await (await anotherBrowser()).open(link.replace(server.url, ""));
  await guest.getByLabel("Passwort").fill("falsch");
  await guest.getByRole("button", { name: "Weiter" }).click();
  await guest.getByText("Das Passwort ist falsch.").waitFor();
  await guest.getByLabel("Passwort").fill("nur für euch");
  await guest.getByRole("button", { name: "Weiter" }).click();
  assert.ok((await load(guest, 0)).content.equals(first.buffer));
  assert.equal((await load(guest, 1)).content.length, 0);

  // Ein zweiter Tempshare hat seinen eigenen Link.
  await button(page, "Weitere Dateien teilen").click();
  await share(page, file("Licht.bin", 10));
  assert.notEqual(await linkOn(page, "Licht.bin"), link);
  assert.equal(await status(link), 200);
}, { serve: serveApp, colorScheme: "dark" });

scenario("Fortschritt sehen und einen laufenden Download abbrechen", ({ open, server }) => onDisk("Film.bin", 45 * 1024 * 1024, async (path) => {
  const page = await open();
  await setUp(page, server);
  await share(page, path);
  const link = await linkOn(page, "Film.bin");
  // Dieser Empfänger nimmt nach dem Anfang nichts mehr ab.
  const [answer] = await once(get(`${link}/0`), "response");
  const aborted = once(answer, "error");
  answer.pause();
  await card(page, "Film.bin").getByText(/^\d+ %, .* von 47,1 MB$/).waitFor();

  await button(page, "Beenden: Film.bin").click();
  await page.getByRole("dialog").getByText("Gerade lädt noch jemand.").waitFor();
  await button(page, "Weiter teilen").click();
  assert.equal(await status(link), 200);
  await button(page, "Beenden: Film.bin").click();
  await page.getByRole("dialog").getByRole("button", { name: "Beenden" }).click();
  await filesField(page).waitFor();
  answer.resume();
  await aborted;
}), { serve: serveApp });

scenario("Ohne das Recht fehlt der Knopf, und der Server lehnt selbst ab", async ({ open, server, anotherBrowser }) => {
  const page = await open();
  await setUp(page, server);
  await createAccount(page, "Alex");
  const alex = await (await anotherBrowser()).open();
  await signIn(alex, "Alex");
  await heading(alex, "Projekte").waitFor();
  await alex.getByText("Verbunden").waitFor();
  const item = alex.getByRole("link", { name: "Kurz teilen" });
  assert.equal(await item.count(), 0);
  await alex.goto(`${server.url}#/teilen`);
  await alex.getByText("Dir fehlt das Recht „Kurz teilen“.").waitFor();
  assert.equal(await filesField(alex).count(), 0);
  // An der Oberfläche vorbei.
  const answer = await alex.evaluate(() => new Promise((resolve, reject) => {
    const socket = new WebSocket("api/temp-shares");
    const files = [{ name: "a", size: 1, modified_at: 1 }];
    const offer = { type: "offer", key: "11".repeat(32), files, password: null, duration_ms: 60_000 };
    socket.onopen = () => socket.send(JSON.stringify(offer));
    socket.onmessage = ({ data }) => {
      const message = JSON.parse(data);
      if (message.type !== "local_address") resolve(message);
    };
    socket.onerror = reject;
  }));
  assert.equal(answer.type, "refused");
  assert.equal(answer.reason, "not_allowed");

  await grant(page, "Alex", "share_temporarily");
  await alex.reload();
  await share(alex, file("Plan.bin", 100));
  const link = await linkOn(alex, "Plan.bin");
  await grant(page, "Alex", "share_temporarily", false);
  await alex.getByText("Der Server hat das Teilen beendet.").waitFor();
  assert.equal(await status(link), 404);

  // Weiß der Browser noch nichts vom fehlenden Recht, nennt der Server den Grund.
  await alex.route("**/api/session", async (route) => {
    const answer = await route.fetch();
    await route.fulfill({ response: answer, json: { ...(await answer.json()), permissions: ["share_temporarily"] } });
  });
  await alex.reload();
  await filesField(alex).setInputFiles(file("Plan.bin", 100));
  await button(alex, "Teilen").click();
  await alex.getByText("Nicht geteilt. Dir fehlt das Recht „Kurz teilen“.").waitFor();
  assert.equal(await filesField(alex).evaluate((input) => input.files.length), 1);
}, { serve: serveApp, serviceWorkers: "block" });

scenario("Nach einem Neustart des Servers gilt derselbe Link", async ({ open, server }) => {
  const page = await open();
  await setUp(page, server);
  const plan = file("Plan.bin", 2_000_000);
  await share(page, plan);
  const link = await linkOn(page, "Plan.bin");
  await server.halt();
  await page.getByText("Die Verbindung zum Server fehlt gerade.").waitFor();
  assert.equal(await button(page, "Um 1 Stunde verlängern: Plan.bin").isDisabled(), true);
  await server.restart();
  await page.evaluate(() => dispatchEvent(new Event("online")));
  await page.getByText("Die Verbindung zum Server fehlt gerade.").waitFor({ state: "detached", timeout: 20_000 });
  assert.equal(await linkOn(page, "Plan.bin"), link);
  const answer = await fetch(`${link}/0`);
  assert.ok(Buffer.from(await answer.arrayBuffer()).equals(plan.buffer));
}, { serve: serveApp });

scenario("Abgelaufenes lässt sich verlängern, mit demselben Link", async ({ open, server }) => {
  const page = await open();
  // Kürzer, als es die Oberfläche anbietet.
  await page.routeWebSocket(/api\/temp-shares/, (socket) => {
    const real = socket.connectToServer();
    socket.onMessage((message) => {
      const offer = typeof message === "string" && JSON.parse(message);
      real.send(offer?.type === "offer" ? JSON.stringify({ ...offer, duration_ms: 1500 }) : message);
    });
  });
  await page.reload();
  await setUp(page, server);
  await share(page, file("Plan.bin", 100));
  const link = await linkOn(page, "Plan.bin");
  await page.getByText("Die Zeit ist um.").waitFor();
  assert.equal(await page.getByRole("img", { name: "QR-Code mit dem Link" }).count(), 0);
  assert.equal(await status(link), 404);
  await button(page, "Um 1 Stunde verlängern: Plan.bin").click();
  await card(page, "Plan.bin").getByText(/^Gilt bis/).waitFor();
  assert.equal(await linkOn(page, "Plan.bin"), link);
  assert.equal(await status(link), 200);
}, { serve: serveApp });

scenario("Eine geänderte Datei fällt beiden Seiten auf", ({ open, server }) => onDisk("Plan.bin", 1000, async (path) => {
  const page = await open();
  await setUp(page, server);
  await share(page, path);
  const link = await linkOn(page, "Plan.bin");
  await writeFile(path, randomBytes(2000));
  const answer = await fetch(`${link}/0`);
  assert.equal(answer.status, 503);
  assert.match(await answer.text(), /nicht mehr lesen/);
  await card(page, "Plan.bin").getByText("„Plan.bin“ lässt sich nicht mehr laden.").waitFor();
}), { serve: serveApp });

scenario("Beim Schließen und Abmelden warnt die Seite, solange geteilt wird", async ({ open, server }) => {
  const page = await open();
  await setUp(page, server);
  await share(page, file("Plan.bin", 100));
  const link = await linkOn(page, "Plan.bin");
  const [warning] = await Promise.all([page.waitForEvent("dialog"), page.close({ runBeforeUnload: true })]);
  assert.equal(warning.type(), "beforeunload");
  await warning.dismiss();
  assert.equal(await status(link), 200);

  // Beim Abmelden steht die Warnung im Fenster, der Browser fragt nicht noch einmal.
  const dialogs = [];
  page.on("dialog", (dialog) => { dialogs.push(dialog.type()); return dialog.accept(); });
  await button(page, "Abmelden").click();
  await page.getByRole("dialog").getByText("Du teilst gerade Dateien.").waitFor();
  await button(page, "Abbrechen").click();
  await signOut(page, "Abmelden");
  assert.deepEqual(dialogs, []);
}, { serve: serveApp });

scenario("Kurz teilen auf dem Handy", async ({ open, server }) => {
  const page = await open();
  await setUp(page, server);
  await nav(page, "Kurz teilen");
  await filesField(page).waitFor();
  await assertFitsPhone(page);
  const name = "Ein_sehr_langer_Dateiname_ohne_Leerzeichen_fuer_die_Hauptbuehne_2027.bin";
  await share(page, file(name, 100), { password: "geheim" });
  assert.equal(await scan(page, name), await linkOn(page, name));
  await assertFitsPhone(page);
}, { serve: serveApp, viewport: { width: 360, height: 740 } });

async function enterLocalAddress(page, address) {
  await page.getByRole("button", { name: /^Adresse (eintragen|ändern)$/ }).click();
  await page.getByLabel("Adresse, zum Beispiel https://lan.example.com").fill(address);
  await button(page, "Speichern").click();
}

scenario("Beide Codes führen zur selben Datei", async ({ open, server, anotherBrowser }) => {
  const page = await open();
  await setUp(page, server);
  const plan = file("Plan.bin", 3_000_000);
  await share(page, plan);
  const [local, internet] = ["Hier im Netz", "Über das Internet"].map((title) => way(page, plan.name, title));
  // Ohne Eintrag gibt es nur den einen Code.
  await local.getByText("weil für den Server keine Adresse im lokalen Netz eingetragen ist").waitFor();
  assert.equal(await local.getByRole("img").count(), 0);
  const link = await scan(page, plan.name, internet);
  assert.ok(link.startsWith(`${server.url}s/`), link);

  await enterLocalAddress(page, "http://lan.example.com");
  await page.getByText("Nicht gespeichert. Die Adresse muss mit https:// beginnen").waitFor();
  await page.getByLabel("Adresse, zum Beispiel https://lan.example.com").fill(server.localUrl);
  await button(page, "Speichern").click();
  // Der neue Code erscheint, ohne neu zu teilen.
  await local.getByRole("img").waitFor();
  const localLink = await scan(page, plan.name, local);
  assert.equal(localLink, link.replace(server.url, server.localUrl));
  assert.equal(await local.locator("code").innerText(), localLink);
  assert.equal(await scan(page, plan.name, internet), link);

  for (const address of [link, localLink]) {
    const guest = await (await anotherBrowser()).context.newPage();
    await guest.goto(address);
    const loaded = await load(guest);
    assert.equal(loaded.name, plan.name);
    assert.ok(loaded.content.equals(plan.buffer), address);
  }

  // Wer die Seite selbst über die lokale Adresse öffnet, hat keinen Code für das Internet.
  const inside = await (await anotherBrowser()).context.newPage();
  await inside.goto(server.localUrl);
  await signIn(inside, "Kim");
  await share(inside, file("Licht.bin", 10));
  const insideLink = await scan(inside, "Licht.bin", way(inside, "Licht.bin", "Hier im Netz"));
  assert.ok(insideLink.startsWith(`${server.localUrl}s/`), insideLink);
  await way(inside, "Licht.bin", "Über das Internet").getByText("weil du die Seite über eine lokale Adresse").waitFor();

  await button(page, "Adresse ändern").click();
  await button(page, "Entfernen").click();
  await local.getByText("keine Adresse im lokalen Netz eingetragen").waitFor();
  assert.equal(await scan(page, plan.name, internet), link);
}, { serve: serveBehindProxy, ignoreHTTPSErrors: true, serviceWorkers: "block" });

scenario("Die lokale Adresse ändern nur Admins, auch auf dem Handy", async ({ open, server, anotherBrowser }) => {
  const page = await open();
  await setUp(page, server);
  await createAccount(page, "Alex");
  await grant(page, "Alex", "share_temporarily");
  await nav(page, "Kurz teilen");
  await enterLocalAddress(page, "https://ein-langer-name.im-lokalen-netz.lan.example.com:8443");
  await page.getByText("Eingetragen ist").waitFor();
  await share(page, file("Plan.bin", 10));
  assert.equal(await scan(page, "Plan.bin"), await linkOn(page, "Plan.bin"));
  assert.match(await linkOn(page, "Plan.bin"), /^https:\/\/ein-langer-name\./);
  await assertFitsPhone(page);
  await button(page, "Adresse ändern").click();
  await assertFitsPhone(page);

  const alex = await (await anotherBrowser()).open();
  await signIn(alex, "Alex");
  await nav(alex, "Kurz teilen");
  await filesField(alex).waitFor();
  await alex.getByText("Verbunden").waitFor();
  assert.equal(await alex.getByText("Adresse im lokalen Netz").count(), 0);
  // An der Oberfläche vorbei.
  const change = (method) => alex.evaluate(async (method) => {
    const headers = { "content-type": "application/json" };
    const body = method === "PUT" ? JSON.stringify({ address: "https://falsch.example.com" }) : undefined;
    return (await fetch("api/local-address", { method, headers, body })).status;
  }, method);
  assert.deepEqual([await change("PUT"), await change("DELETE")], [403, 403]);
  await share(alex, file("Ton.bin", 10));
  assert.match(await linkOn(alex, "Ton.bin"), /^https:\/\/ein-langer-name\./);
}, { serve: serveApp, viewport: { width: 360, height: 740 } });
