// Klicktests für die Dateien im Projekt mit dem echten Server.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { assertFitsPhone, button, createAccount, createProject, grant, nav, openProject, openVersionChoice, scenario, serveApp, setUp, signIn } from "./browser.mjs";

const PART = 1024 * 1024;
const LONG = "Ein ziemlich langer Name für einen Ordner mit Plänen";
const PHONE = { width: 390, height: 844 };
const allSent = (page) => page.getByText("Alles ist auf dem Server").waitFor();
const file = (name, content) => ({ name, mimeType: "application/octet-stream", buffer: Buffer.from(content) });
const pick = (page, files) =>
  page.locator('input[type=file][aria-label="Dateien hochladen"]').setInputFiles(files);
const entry = (page, name) => page.locator(".rows > li").filter({ has: page.getByText(name, { exact: true }) });
const uploads = (page) => page.getByRole("list", { name: "Hochladen" }).getByRole("listitem");
const place = (page, name) => page.getByRole("heading", { level: 2, name, exact: true }).waitFor();
const dialog = (page) => page.getByRole("dialog");
const openFolder = async (page, name) => {
  await entry(page, name).getByRole("link").click();
  await place(page, name);
};

/** Sammelt, ab welchem Byte ein Tab oder alle Tabs eines Browsers Teile senden. */
function offsetsOf(source) {
  const offsets = [];
  source.on("request", (request) => {
    const offset = new URL(request.url()).searchParams.get("offset");
    if (offset) offsets.push(Number(offset));
  });
  return offsets;
}

/**
 * Der Teil, der beim Schließen der Seite unterwegs war, kommt vielleicht noch an. Fehlt er
 * dem Server, geht er noch einmal weg, sonst nicht. Alles davor darf nie doppelt kommen.
 */
const withoutRepeat = (offsets) => offsets.filter((offset, index) => index !== 3 || offset !== 2 * PART);

async function setOffline(context, isOffline) {
  if (isOffline) {
    // Fällt das Netz mitten im Verbinden weg, wartet die Seite noch auf ihre Frist.
    for (const page of context.pages()) await page.getByText("Verbunden", { exact: true }).waitFor();
  }
  await context.setOffline(isOffline);
  for (const page of context.pages()) {
    await page.evaluate((name) => dispatchEvent(new Event(name)), isOffline ? "offline" : "online");
  }
}

async function openFiles(page, project = "Stadtfest") {
  await openProject(page, project);
  await page.getByRole("navigation", { name: "Bereiche des Projekts" }).getByRole("link", { name: "Dateien" }).click();
  await place(page, "Dateien");
}

async function createFolder(page, name) {
  await button(page, "Neuer Ordner").click();
  await dialog(page).getByLabel("Name").fill(name);
  await dialog(page).getByRole("button", { name: "Anlegen" }).click();
  await dialog(page).waitFor({ state: "detached" });
  await entry(page, name).waitFor();
}

async function download(page, name) {
  const [started] = await Promise.all([
    page.waitForEvent("download"),
    page.getByRole("link", { name: `Herunterladen: ${name}` }).click(),
  ]);
  assert.equal(started.suggestedFilename(), name);
  return readFile(await started.path());
}

/** Kim ist als Admin angemeldet und steht bei den Dateien eines Projekts. */
async function start({ open, server }) {
  const page = await open();
  await setUp(page, server);
  await createProject(page, { name: "Stadtfest" });
  await openFiles(page);
  return page;
}

scenario("Hochladen, abbrechen, nach dem Neuladen fortsetzen, herunterladen", async (tools) => {
  const page = await start(tools);
  const plan = Buffer.alloc(3 * PART + 17, "Bühnenplan ");
  // Nach zwei Teilen kommt nichts mehr an.
  const offsets = offsetsOf(page);
  await page.route(/api\/files\/upload\?/, async (route) => {
    if (offsets.length !== 3) await route.continue();
  });
  await pick(page, [file("Plan.pdf", plan)]);
  await uploads(page).getByText("2,0 MB von 3,1 MB").waitFor();
  await page.getByRole("progressbar", { name: "Hochladen: Plan.pdf" }).waitFor();
  assert.equal(await entry(page, "Plan.pdf").count(), 0);

  // Die Datei liegt im Browser. Darum fragt die Seite nicht nach und macht von selbst weiter.
  const asked = [];
  page.on("dialog", (question) => {
    asked.push(question.type());
    return question.accept();
  });
  await page.reload();
  await entry(page, "Plan.pdf").waitFor();
  assert.deepEqual(asked, []);
  assert.deepEqual(withoutRepeat(offsets), [0, PART, 2 * PART, 3 * PART]);
  // Vorher kennt der Server die neue Datei noch nicht.
  await allSent(page);
  assert.ok((await download(page, "Plan.pdf")).equals(plan));
}, { serve: serveApp });

scenario("Anhalten, fortsetzen und ohne Verbindung weitermachen", async (tools) => {
  const page = await start(tools);
  await page.evaluate(() => navigator.serviceWorker.ready);
  let isHeld = true;
  await page.route(/api\/files\/upload\?/, async (route) => {
    if (!isHeld) await route.continue();
  });
  const plan = Buffer.alloc(PART + 5, "Licht ");
  await pick(page, [file("Licht.txt", plan), file("Falsch.txt", "x")]);
  await button(page, "Abbrechen: Falsch.txt").click();
  await button(page, "Anhalten: Licht.txt").click();
  await uploads(page).getByText("Angehalten").waitFor();
  await button(page, "Fortsetzen: Licht.txt").click();
  await uploads(page).getByText("0 Bytes von").waitFor();

  await tools.server.halt();
  await uploads(page).getByText("Geht weiter, sobald die Verbindung zum Server steht.").waitFor({ timeout: 40_000 });
  await page.getByText(/^Du bist offline\./).waitFor();
  await createFolder(page, "Ton");
  isHeld = false;
  await tools.server.restart();
  await entry(page, "Licht.txt").waitFor({ timeout: 60_000 });
  assert.equal(await entry(page, "Falsch.txt").count(), 0);
  assert.ok((await download(page, "Licht.txt")).equals(plan));
}, { serve: serveApp });

const WAITS = "Geht weiter, sobald die Verbindung zum Server steht.";

/** Lädt neu, bis die Seite auch ohne Netz startet. */
async function prepareOffline(page) {
  await page.evaluate(() => navigator.serviceWorker.ready);
  await page.reload();
  await place(page, "Dateien");
  await allSent(page);
}

scenario("Ohne Verbindung hinzugefügt: übersteht das Neuladen und kommt genau einmal an", async (tools) => {
  const page = await start(tools);
  await pick(page, [file("Rider.txt", "alt")]);
  await entry(page, "Rider.txt").waitFor();
  await prepareOffline(page);
  await setOffline(tools.context, true);
  await page.getByText(/^Du bist offline\..*Neue Dateien kannst du schon hinzufügen\./).waitFor();

  const plan = Buffer.alloc(2 * PART + 9, "Stromplan ");
  assert.ok(await button(page, "Dateien hochladen").isEnabled());
  await pick(page, [file("Plan.pdf", plan), file("Irrtum.txt", "x"), file("Rider.txt", "daneben")]);
  await uploads(page).filter({ hasText: "Plan.pdf" }).getByText(WAITS).waitFor();
  await uploads(page).getByText("Hier gibt es schon eine Datei „Rider.txt“.").waitFor();
  await (await openVersionChoice(page, "Rider.txt")).setFiles(file("Rider neu.txt", "zweite"));
  await uploads(page).getByText("Neue Fassung von „Rider.txt“").waitFor();
  await button(page, "Abbrechen: Irrtum.txt").click();
  await uploads(page).filter({ hasText: "Irrtum.txt" }).waitFor({ state: "detached" });
  await page.getByText("Diese Dateien liegen in diesem Browser, auch wenn du die Seite schließt.").waitFor();

  await page.reload();
  await uploads(page).filter({ hasText: "Plan.pdf" }).getByText(WAITS).waitFor();
  assert.equal(await uploads(page).count(), 3);
  await page.getByText("3 Einträge warten auf den Server").waitFor();
  await button(page, "Abmelden").click();
  await dialog(page).getByText("3 Einträge sind noch nicht auf dem Server, darunter 3 Dateien für Projekte.").waitFor();
  await dialog(page).getByRole("button", { name: "Abbrechen" }).click();

  // Die Frage von vorhin steht nach dem Neuladen auch noch da.
  await button(page, "Beide behalten: Rider.txt").click();
  await uploads(page).getByText(WAITS).nth(2).waitFor();
  await setOffline(tools.context, false);
  await entry(page, "Plan.pdf").waitFor({ timeout: 40_000 });
  await entry(page, "Rider.txt").nth(1).waitFor();
  await allSent(page);
  assert.equal(await uploads(page).count(), 0);
  await page.reload();
  await place(page, "Dateien");
  await allSent(page);

  const other = await (await tools.anotherBrowser()).open();
  await signIn(other, "Kim");
  await openFiles(other);
  await entry(other, "Plan.pdf").waitFor();
  assert.equal(await other.locator(".rows > li").count(), 3);
  assert.equal(await entry(other, "Irrtum.txt").count(), 0);
  await entry(other, "Rider.txt").filter({ hasText: "6 Bytes" }).waitFor();
  await entry(other, "Rider.txt").filter({ hasText: "7 Bytes" }).waitFor();
  assert.ok((await download(other, "Plan.pdf")).equals(plan));
}, { serve: serveApp });

scenario("Verworfen ist eine Datei erst, wenn sie auch vom Gerät gelöscht ist", async (tools) => {
  const page = await start(tools);
  await prepareOffline(page);
  await setOffline(tools.context, true);
  await page.getByText(/^Du bist offline\./).waitFor();
  await pick(page, [file("Irrtum.txt", "x")]);
  const row = uploads(page).filter({ hasText: "Irrtum.txt" });
  await row.getByText(WAITS).waitFor();

  // Solange dieser Zugriff offen ist, kann der Browser nichts löschen.
  await page.evaluate(async () => {
    const { name } = (await indexedDB.databases()).find((one) => one.name.startsWith("event-planner-uploads-"));
    const database = await new Promise((resolve, reject) => {
      const request = indexedDB.open(name);
      request.onsuccess = () => resolve(request.result);
      request.onerror = () => reject(request.error);
    });
    const entries = database.transaction("entries", "readwrite").objectStore("entries");
    window.isBlocked = true;
    const block = () => {
      if (window.isBlocked) entries.count().onsuccess = block;
      else database.close();
    };
    block();
  });
  await button(page, "Abbrechen: Irrtum.txt").click();
  await page.evaluate(() => new Promise((resolve) => setTimeout(resolve, 300)));
  assert.equal(await row.count(), 1, "steht noch da, solange sie auf dem Gerät liegt");
  await page.evaluate(() => { window.isBlocked = false; });
  await row.waitFor({ state: "detached" });

  await page.reload();
  await page.getByText(/^Du bist offline\./).waitFor();
  await setOffline(tools.context, false);
  await allSent(page);
  assert.equal(await uploads(page).count(), 0);
  assert.equal(await entry(page, "Irrtum.txt").count(), 0);
}, { serve: serveApp });

scenario("Zwei Tabs laden dieselbe Datei nicht doppelt hoch", async (tools) => {
  const first = await start(tools);
  await allSent(first);
  const second = await tools.open();
  await openFiles(second);
  await allSent(second);
  await setOffline(tools.context, true);
  await second.getByText(/^Du bist offline\./).waitFor();
  const plan = Buffer.alloc(3 * PART + 1, "Plan ");
  await pick(first, [file("Plan.pdf", plan), file("Weg.txt", "x")]);
  // Der andere Tab sieht sie und kann sie verwerfen.
  await uploads(second).filter({ hasText: "Plan.pdf" }).getByText(WAITS).waitFor();
  await button(second, "Abbrechen: Weg.txt").click();
  await uploads(first).filter({ hasText: "Weg.txt" }).waitFor({ state: "detached" });

  // Nach zwei Teilen hängt es, bis der Tab zugeht, der gerade hochlädt.
  const senders = [];
  const offsets = [];
  let isHeld = true;
  await tools.context.route(/api\/files\/upload\?/, async (route) => {
    senders.push(route.request().frame().page());
    offsets.push(Number(new URL(route.request().url()).searchParams.get("offset")));
    if (offsets.length <= 2 || !isHeld) await route.continue();
  });
  await setOffline(tools.context, false);
  const deadline = Date.now() + 40_000;
  while (offsets.length < 3 && Date.now() < deadline) await first.waitForTimeout(50);
  // Zeit genug, damit auch der andere Tab anfangen könnte.
  await first.waitForTimeout(1500);
  assert.deepEqual(offsets, [0, PART, 2 * PART]);
  assert.equal(new Set(senders).size, 1);
  isHeld = false;
  const rest = senders[0] === first ? second : first;
  await senders[0].close();
  await entry(rest, "Plan.pdf").waitFor();
  await allSent(rest);
  assert.deepEqual(withoutRepeat(offsets), [0, PART, 2 * PART, 3 * PART]);
  assert.equal(await rest.locator(".rows > li").count(), 1);
  assert.equal(await uploads(rest).count(), 0);
  assert.ok((await download(rest, "Plan.pdf")).equals(plan));
}, { serve: serveApp });

scenario("Ist der Server mit derselben Datei noch beschäftigt, geht es von selbst weiter", async (tools) => {
  const page = await start(tools);
  await allSent(page);
  // So antwortet der Server, wenn der Tab, der sie hochlud, gerade erst zugegangen ist.
  let busy = 2;
  await tools.context.route(/api\/files\/upload$/, async (route) => {
    if (busy === 0) return route.continue();
    busy -= 1;
    await route.fulfill({ status: 409, json: { error: "Diese Datei wird gerade schon übertragen" } });
  });
  await pick(page, [file("Plan.txt", "Plan")]);
  await entry(page, "Plan.txt").waitFor();
  await allSent(page);
  assert.equal(busy, 0);
  assert.equal(await uploads(page).count(), 0);
  assert.equal((await download(page, "Plan.txt")).toString(), "Plan");
}, { serve: serveApp });

scenario("Fehlt beim Hochladen inzwischen das Recht, bleibt die Datei mit dem Grund stehen", async (tools) => {
  const page = await start(tools);
  await createAccount(page, "Alex", ["read_projects", "read_files", "write_files", "download_files", "write_direct"]);
  await allSent(page);
  const browser = await tools.anotherBrowser();
  const alex = await browser.open();
  await signIn(alex, "Alex");
  await openFiles(alex);
  await prepareOffline(alex);
  await setOffline(browser.context, true);
  await pick(alex, [file("Plan.txt", "Plan")]);
  await uploads(alex).getByText(WAITS).waitFor();
  await alex.getByRole("link", { name: "Überblick" }).click();
  // Hochladen darf Alex noch, für Nachrichten. Erst den Eintrag lehnt der Server ab.
  await grant(page, "Alex", "write_files", false);
  await setOffline(browser.context, false);
  await alex.getByText("„Plan.txt“ ist nicht hochgeladen. Im Projekt unter „Dateien“ steht, warum.").waitFor({ timeout: 40_000 });
  await alex.getByRole("link", { name: "Dateien", exact: true }).click();
  const reason = uploads(alex).getByText("Nicht hochgeladen. Dafür fehlt das Recht „Dateien schreiben“.");
  await reason.waitFor();
  assert.equal(await entry(alex, "Plan.txt").count(), 0);
  // Der Grund steht nur einmal da.
  assert.equal(await alex.getByRole("region", { name: "Abgelehnte Änderungen" }).count(), 0);
  await alex.reload();
  await reason.waitFor();
  await alex.getByText("1 Eintrag wartet auf den Server").waitFor();

  await grant(page, "Alex", "write_files");
  await button(alex, "Noch einmal: Plan.txt").click();
  await entry(alex, "Plan.txt").waitFor();
  await allSent(alex);
  await openFiles(page);
  assert.equal((await download(page, "Plan.txt")).toString(), "Plan");
  assert.equal(await entry(page, "Plan.txt").count(), 1);

  // Die Seite erfährt beim Laden gleich, dass Alex wieder schreiben darf.
  await alex.reload();
  await button(alex, "Dateien hochladen").waitFor();
  await allSent(alex);
  // Ohne Zugriff auf das Projekt steht sie unter „Projekte“.
  await setOffline(browser.context, true);
  await pick(alex, [file("Nachtrag.txt", "neu")]);
  await uploads(alex).getByText(WAITS).waitFor();
  for (const right of ["read_projects", "write_files"]) await grant(page, "Alex", right, false);
  await setOffline(browser.context, false);
  await alex.getByText("Dieses Projekt gibt es hier nicht").waitFor({ timeout: 40_000 });
  await nav(alex, "Projekte");
  // Je nachdem, was die Seite zuerst erfährt, fehlt das Projekt oder das Recht.
  await uploads(alex).getByText(/^Nicht hochgeladen\. D/).waitFor();
  await button(alex, "Abbrechen: Nachtrag.txt").click();
  await allSent(alex);
}, { serve: serveApp });

scenario("Reicht der Platz auf dem Gerät nicht, sagt die Seite das sofort", async (tools) => {
  const page = await start(tools);
  await allSent(page);
  await page.evaluate(() => {
    navigator.storage.estimate = async () => ({ quota: 1000, usage: 990 });
  });
  await setOffline(tools.context, true);
  await page.getByText(/^Du bist offline\./).waitFor();
  await pick(page, [file("Film.mov", "zu groß für zehn Bytes"), file("Kurz.txt", "passt")]);
  await page.getByText("„Film.mov“ ist nicht hinzugefügt. Der Speicher für diese Seite ist voll.").waitFor();
  await uploads(page).getByText(WAITS).waitFor();
  assert.equal(await uploads(page).count(), 1);
  await setOffline(tools.context, false);
  await entry(page, "Kurz.txt").waitFor({ timeout: 40_000 });

  // Mit Verbindung geht es ohne Kopie auf dem Gerät. Dann muss die Seite offen bleiben.
  await page.route(/api\/files\/upload\?/, () => {});
  await pick(page, [file("Film.mov", "zu groß für zehn Bytes")]);
  await uploads(page).getByText("0 Bytes von").waitFor();
  await page.getByText("Lass die Seite offen, bis alles hochgeladen ist.").waitFor();
  await button(page, "Abmelden").click();
  await dialog(page).getByText("Es werden noch Dateien hochgeladen. Beim Abmelden bricht das ab").waitFor();
  await dialog(page).getByRole("button", { name: "Abbrechen" }).click();
  const asked = page.waitForEvent("dialog");
  const reloaded = page.reload();
  assert.equal((await asked).type(), "beforeunload");
  await (await asked).accept();
  await reloaded;
  await place(page, "Dateien");
  assert.equal(await uploads(page).count(), 0);
}, { serve: serveApp });

scenario("Dateien warten auch, wenn der Browser nur reine Bytes speichert", async (tools) => {
  const page = await start(tools);
  await prepareOffline(page);
  // So verhält sich WebKit in privaten Fenstern.
  await page.evaluate(() => {
    window.refused = 0;
    const put = IDBObjectStore.prototype.put;
    IDBObjectStore.prototype.put = function (value, ...key) {
      const request = put.call(this, value, ...key);
      if (value instanceof Blob) {
        window.refused += 1;
        this.transaction.abort();
      }
      return request;
    };
  });
  await setOffline(tools.context, true);
  const plan = Buffer.alloc(PART + 5, "Stromplan ");
  await pick(page, [file("Plan.pdf", plan), file("Leer.txt", "")]);
  await uploads(page).getByText(WAITS).nth(1).waitFor();
  assert.equal(await page.evaluate(() => window.refused), 2);
  await page.reload();
  await uploads(page).getByText(WAITS).nth(1).waitFor();
  await setOffline(tools.context, false);
  await entry(page, "Plan.pdf").waitFor({ timeout: 40_000 });
  await entry(page, "Leer.txt").waitFor();
  await allSent(page);
  assert.ok((await download(page, "Plan.pdf")).equals(plan));
}, { serve: serveApp });

scenario("Gleicher Name: neue Fassung oder beide behalten", async (tools) => {
  const page = await start(tools);
  await pick(page, [file("Plan.txt", "eins")]);
  await entry(page, "Plan.txt").getByText("4 Bytes").waitFor();
  await pick(page, [file("Plan.txt", "zweite")]);
  await uploads(page).getByText("Hier gibt es schon eine Datei „Plan.txt“.").waitFor();
  await button(page, "Als neue Fassung: Plan.txt").click();
  await entry(page, "Plan.txt").getByText("6 Bytes").waitFor();
  // Die Seite zeigt sie schon, bevor der Server sie hat.
  await allSent(page);
  assert.equal((await download(page, "Plan.txt")).toString(), "zweite");

  await pick(page, [file("Plan.txt", "daneben")]);
  await button(page, "Beide behalten: Plan.txt").click();
  await entry(page, "Plan.txt").nth(1).waitFor();

  // Eine Fassung darf anders heißen, die Datei behält ihren Namen.
  await pick(page, [file("Ton.txt", "a")]);
  await entry(page, "Ton.txt").waitFor();
  await (await openVersionChoice(page, "Ton.txt")).setFiles(file("Ton neu.txt", "neuer Ton"));
  await entry(page, "Ton.txt").getByText("9 Bytes").waitFor();
  await allSent(page);
  assert.equal((await download(page, "Ton.txt")).toString(), "neuer Ton");
}, { serve: serveApp });

scenario("Herunterladen wartet, bis der Server die neue Fassung kennt", async (tools) => {
  const page = await start(tools);
  // Hält auf Wunsch auf, was der Browser beim Abgleich sendet.
  let held;
  await page.routeWebSocket(/api\/sync/, (socket) => {
    const server = socket.connectToServer();
    socket.onMessage((message) => (held ? held.push([server, message]) : server.send(message)));
  });
  // Erst neue Verbindungen laufen darüber.
  await page.reload();
  await place(page, "Dateien");
  await pick(page, [file("Plan.txt", "eins")]);
  await entry(page, "Plan.txt").waitFor();
  await allSent(page);
  assert.equal((await download(page, "Plan.txt")).toString(), "eins");

  held = [];
  await (await openVersionChoice(page, "Plan.txt")).setFiles(file("Plan.txt", "zweite"));
  const row = entry(page, "Plan.txt");
  await row.getByText("6 Bytes").waitFor();
  await row.getByText("Herunterladen geht, sobald diese Fassung beim Server ist.").waitFor();
  assert.ok(await button(page, "Herunterladen: Plan.txt").isDisabled());
  assert.ok(await button(page, "Ansehen: Plan.txt").isDisabled());

  const messages = held;
  held = undefined;
  assert.notEqual(messages.length, 0);
  for (const [server, message] of messages) server.send(message);
  assert.equal((await download(page, "Plan.txt")).toString(), "zweite");
  await button(page, "Ansehen: Plan.txt").click();
  await page.getByRole("dialog").getByText("zweite", { exact: true }).waitFor();
  await button(page, "Schließen").click();
  await row.getByText("sobald diese Fassung").waitFor({ state: "detached" });
}, { serve: serveApp });

scenario("Hat jemand anderes eine neue Fassung hochgeladen, geht keine verloren", async (tools) => {
  const page = await start(tools);
  await pick(page, [file("Plan.txt", "eins")]);
  await entry(page, "Plan.txt").waitFor();
  await allSent(page);
  const other = await (await tools.anotherBrowser()).open();
  await signIn(other, "Kim");
  await openFiles(other);
  await entry(other, "Plan.txt").waitFor();

  let release;
  const held = new Promise((resolve) => (release = resolve));
  await page.route(/api\/files\/upload\?/, async (route) => {
    await held;
    await route.continue();
  });
  await (await openVersionChoice(page, "Plan.txt")).setFiles(file("Plan.txt", "von hier"));
  await uploads(page).getByText("0 Bytes von 8 Bytes").waitFor();
  await (await openVersionChoice(other, "Plan.txt")).setFiles(file("Plan.txt", "von dort drüben"));
  await entry(page, "Plan.txt").getByText("16 Bytes").waitFor();
  release();
  await uploads(page).getByText("Inzwischen hat jemand anderes eine neue Fassung hochgeladen.").waitFor();
  await button(page, "Als eigene Datei: Plan.txt").click();
  await entry(page, "Plan.txt").nth(1).waitFor();
  await entry(page, "Plan.txt").filter({ hasText: "16 Bytes" }).waitFor();
  await entry(page, "Plan.txt").filter({ hasText: "8 Bytes" }).waitFor();
}, { serve: serveApp });

scenario("Ändert sich die Liste bei offener Dateiauswahl, geht die gewählte Fassung nicht verloren", async (tools) => {
  const page = await start(tools);
  await pick(page, [file("Plan.txt", "eins"), file("Ton.txt", "a")]);
  await entry(page, "Ton.txt").waitFor();
  await allSent(page);
  const other = await (await tools.anotherBrowser()).open();
  await signIn(other, "Kim");
  await openFiles(other);

  // Jemand ändert eine andere Datei. Der Knopf behält dabei den Tastaturfokus.
  let choice = await openVersionChoice(page, "Plan.txt");
  await (await openVersionChoice(other, "Ton.txt")).setFiles(file("Ton.txt", "neuer Ton"));
  await entry(page, "Ton.txt").getByText("9 Bytes").waitFor();
  const focused = await page.evaluate(() => document.activeElement.getAttribute("aria-label"));
  assert.equal(focused, "Neue Fassung: Plan.txt");
  await choice.setFiles(file("Plan.txt", "zweite"));
  await entry(page, "Plan.txt").getByText("6 Bytes").waitFor();
  await allSent(page);
  await entry(other, "Plan.txt").getByText("6 Bytes").waitFor();

  // Jemand ändert dieselbe Datei. Dann entscheidet die Person, was gelten soll.
  choice = await openVersionChoice(page, "Plan.txt");
  await (await openVersionChoice(other, "Plan.txt")).setFiles(file("Plan.txt", "von dort drüben"));
  await entry(page, "Plan.txt").getByText("16 Bytes").waitFor();
  await choice.setFiles(file("Plan.txt", "von hier"));
  await uploads(page).getByText("Inzwischen hat jemand anderes eine neue Fassung hochgeladen.").waitFor();
  await button(page, "Als eigene Datei: Plan.txt").click();
  await entry(page, "Plan.txt").nth(1).waitFor();

  // Jemand löscht sie.
  choice = await openVersionChoice(page, "Ton.txt");
  await button(other, "Bearbeiten: Ton.txt").click();
  await dialog(other).getByRole("button", { name: "Löschen" }).click();
  await other.getByRole("dialog", { name: "Datei löschen?" }).getByRole("button", { name: "Löschen" }).click();
  await entry(page, "Ton.txt").waitFor({ state: "detached" });
  await choice.setFiles(file("Ton.txt", "noch neuer"));
  await uploads(page).getByText("Die Datei wurde inzwischen gelöscht.").waitFor();
}, { serve: serveApp });

scenario("Ordner anlegen, umbenennen, verschieben und löschen, nur mit der Tastatur", async (tools) => {
  const page = await start(tools);
  const press = async (name, role = "button", within = page) => {
    const target = within.getByRole(role, { name, exact: role === "button" });
    await target.waitFor();
    // Mit Tab erreichbar, nicht nur mit der Maus.
    for (let tries = 0; !(await target.evaluate((element) => element === document.activeElement)); tries += 1) {
      assert.ok(tries < 60, `mit Tab nicht erreichbar: ${name}`);
      await page.keyboard.press("Tab");
    }
    await page.keyboard.press("Enter");
  };
  for (const name of ["Licht", "Pläne"]) {
    await press("Neuer Ordner");
    await dialog(page).waitFor();
    await page.keyboard.type(name);
    await page.keyboard.press("Enter");
    await entry(page, name).waitFor();
    await dialog(page).waitFor({ state: "detached" });
  }
  const chooser = page.waitForEvent("filechooser");
  await press("Dateien hochladen");
  await (await chooser).setFiles([file("Rigg.txt", "Rigg")]);
  await entry(page, "Rigg.txt").waitFor();

  const move = async (name, letters) => {
    await press(`Bearbeiten: ${name}`);
    await dialog(page).waitFor();
    await page.keyboard.press("Tab");
    await page.keyboard.type(letters);
    await press("Speichern");
    await dialog(page).waitFor({ state: "detached" });
  };
  await move("Rigg.txt", "Pl");
  await move("Pläne", "Li");
  await press(/^Licht/, "link");
  await place(page, "Licht");
  await press(/^Pläne/, "link");
  await place(page, "Pläne");
  await entry(page, "Rigg.txt").waitFor();

  await press("Bearbeiten: Rigg.txt");
  await dialog(page).waitFor();
  await page.keyboard.press("Control+A");
  await page.keyboard.type("Rigg 2.txt");
  await page.keyboard.press("Enter");
  await entry(page, "Rigg 2.txt").waitFor();
  await dialog(page).waitFor({ state: "detached" });

  await press("Bearbeiten: Rigg 2.txt");
  await dialog(page).waitFor();
  await press("Löschen", "button", dialog(page));
  await page.getByRole("dialog", { name: "Datei löschen?" }).waitFor();
  await press("Löschen", "button", dialog(page));
  await page.getByText("Hier liegt noch nichts").waitFor();
}, { serve: serveApp });

scenario("Löschen nennt den Inhalt eines Ordners", async (tools) => {
  const page = await start(tools);
  await createFolder(page, "Licht");
  await openFolder(page, "Licht");
  await pick(page, [file("a.txt", "a"), file("b.txt", "b")]);
  await entry(page, "b.txt").waitFor();
  await button(page, "Bearbeiten: b.txt").click();
  await dialog(page).getByRole("button", { name: "Löschen" }).click();
  await page.getByRole("dialog", { name: "Datei löschen?" }).getByRole("button", { name: "Löschen" }).click();
  await entry(page, "b.txt").waitFor({ state: "detached" });
  await place(page, "Licht");

  await page.getByRole("navigation", { name: "Ordner darüber" }).getByRole("link", { name: "Dateien" }).click();
  await button(page, "Bearbeiten: Licht").click();
  await dialog(page).getByRole("button", { name: "Löschen" }).click();
  const question = page.getByRole("dialog", { name: "Ordner löschen?" });
  await question.getByText(/was darin liegt: 1 Eintrag/).waitFor();
  await question.getByRole("button", { name: "Löschen" }).click();
  await page.getByText("Hier liegt noch nichts").waitFor();
}, { serve: serveApp });

scenario("Ohne Zugriff erscheint die Datei nicht", async (tools) => {
  const page = await start(tools);
  await createAccount(page, "Alex");
  await grant(page, "Alex", "write_files");
  await pick(page, [file("Geheim.txt", "geheim")]);
  await entry(page, "Geheim.txt").waitFor();
  await allSent(page);
  const address = await page.getByRole("link", { name: "Herunterladen: Geheim.txt" }).getAttribute("href");

  const alex = await (await tools.anotherBrowser()).open();
  await signIn(alex, "Alex");
  await openFiles(alex);
  await allSent(alex);
  await alex.getByText("Hier liegt noch nichts").waitFor();
  assert.equal(await alex.evaluate(async (address) => (await fetch(address)).status, address), 404);
  // Eigenes sieht Alex, und der Admin auch.
  await pick(alex, [file("Eigene.txt", "eigene")]);
  await entry(alex, "Eigene.txt").waitFor();
  await entry(page, "Eigene.txt").waitFor();
  assert.equal(await entry(alex, "Geheim.txt").count(), 0);
}, { serve: serveApp });

const deletedRow = (page, name) => page.locator(".row.deleted").filter({ has: page.getByText(name, { exact: true }) });
async function remove(page, name) {
  await button(page, `Bearbeiten: ${name}`).click();
  await dialog(page).getByRole("button", { name: "Löschen" }).click();
  await dialog(page).getByText("Unter „Gelöschtes“ kannst du das rückgängig machen.").waitFor();
  await dialog(page).getByRole("button", { name: "Löschen" }).click();
  await dialog(page).waitFor({ state: "detached" });
  await entry(page, name).waitFor({ state: "detached" });
}
async function restore(page, name) {
  await button(page, `Wiederherstellen: ${name}`).click();
  await page.getByText(`„${name}“ ist wiederhergestellt.`).waitFor();
}

scenario("Die Dateiseite bietet nur an, was die Person darf", async (tools) => {
  const page = await start(tools);
  await createAccount(page, "Alex", ["read_projects", "read_files", "view_all_files"]);
  await createFolder(page, "Licht");
  await pick(page, [file("Plan.txt", "Plan")]);
  await entry(page, "Plan.txt").waitFor();
  await allSent(page);
  const alex = await (await tools.anotherBrowser()).open();
  await signIn(alex, "Alex");
  await openFiles(alex);
  const buttons = async () => {
    const found = await alex.locator("section[aria-label=Dateien]").locator("button:visible, a.button:visible").all();
    return Promise.all(found.map((one) => one.textContent()));
  };
  await entry(alex, "Plan.txt").waitFor();
  await alex.getByText("Zum Ändern fehlt dir das Recht „Dateien schreiben“.").waitFor();
  await alex.getByText("Zum Herunterladen fehlt dir das Recht „Dateien herunterladen“.").waitFor();
  // Der Ordner und die Datei. Wer Zugriff hat, darf Alex sehen.
  assert.deepEqual(await buttons(), ["Zugriff", "Ansehen", "Zugriff"]);

  await grant(page, "Alex", "download_files");
  await alex.reload();
  assert.equal((await download(alex, "Plan.txt")).toString(), "Plan");
  assert.deepEqual(await buttons(), ["Zugriff", "Ansehen", "Herunterladen", "Zugriff"]);

  // Wer nur schreiben darf, lädt hoch und sieht danach nichts davon.
  for (const right of ["read_files", "view_all_files", "download_files"]) await grant(page, "Alex", right, false);
  await grant(page, "Alex", "write_files");
  await alex.reload();
  await alex.getByText("Du darfst hier nur schreiben.").waitFor();
  assert.deepEqual(await buttons(), ["Dateien hochladen", "Neuer Ordner"]);
  assert.equal(await alex.getByText("Hier liegt noch nichts").count(), 0);
  await pick(alex, [file("Von Alex.txt", "neu")]);
  await entry(page, "Von Alex.txt").waitFor();
  await allSent(alex);
  await entry(alex, "Von Alex.txt").waitFor({ state: "detached" });
}, { serve: serveApp });

scenario("Gelöschtes kommt zurück: Datei einzeln, Ordner samt Inhalt", async (tools) => {
  const page = await start(tools);
  const plan = Buffer.alloc(PART + 9, "Rigg ");
  await createFolder(page, "Licht");
  await openFolder(page, "Licht");
  await pick(page, [file("Rigg.txt", plan), file("Notiz.txt", "Notiz")]);
  await entry(page, "Notiz.txt").waitFor();
  await remove(page, "Rigg.txt");
  await openFiles(page);
  await remove(page, "Licht");

  await nav(page, "Gelöschtes");
  await deletedRow(page, "Licht").getByText("Ordner in Stadtfest, kommt mit 1 Eintrag darin zurück").waitFor();
  assert.equal(await deletedRow(page, "Notiz.txt").count(), 0);
  await deletedRow(page, "Rigg.txt").getByText(/^Der Ordner darüber ist auch gelöscht\./).waitFor();
  await assertFitsPhone(page);
  await restore(page, "Rigg.txt");
  await openFiles(page);
  assert.ok((await download(page, "Rigg.txt")).equals(plan));

  await nav(page, "Gelöschtes");
  await restore(page, "Licht");
  await page.getByText("Hier ist nichts").waitFor();
  await openFiles(page);
  await openFolder(page, "Licht");
  await entry(page, "Rigg.txt").waitFor();
  assert.equal((await download(page, "Notiz.txt")).toString(), "Notiz");
}, { serve: serveApp, viewport: PHONE });

scenario("Gelöschtes ohne Zugriff erscheint auch unter „Gelöschtes“ nicht", async (tools) => {
  const page = await start(tools);
  await createAccount(page, "Alex");
  await grant(page, "Alex", "write_files");
  await pick(page, [file("Geheim.txt", "geheim")]);
  await entry(page, "Geheim.txt").waitFor();
  await allSent(page);
  const alex = await (await tools.anotherBrowser()).open();
  await signIn(alex, "Alex");
  await openFiles(alex);
  await pick(alex, [file("Eigene.txt", "eigene")]);
  await entry(alex, "Eigene.txt").waitFor();
  await remove(alex, "Eigene.txt");
  await remove(page, "Geheim.txt");
  await allSent(page);

  // Erst wenn Alex danach etwas Neues von Kim hat, wäre auch die Löschung da.
  await createFolder(page, "Licht");
  await nav(page, "Projekte");
  await createProject(page, { name: "Hafenkonzert" });
  await nav(alex, "Projekte");
  await alex.getByRole("link", { name: /Hafenkonzert/ }).waitFor();
  await nav(alex, "Gelöschtes");
  await deletedRow(alex, "Eigene.txt").waitFor();
  assert.equal(await alex.locator(".row.deleted").count(), 1);
  await nav(page, "Gelöschtes");
  await deletedRow(page, "Geheim.txt").waitFor();
  await restore(alex, "Eigene.txt");
  await openFiles(alex);
  assert.equal((await download(alex, "Eigene.txt")).toString(), "eigene");
}, { serve: serveApp });

scenario("Dateien passen aufs Handy", async (tools) => {
  const page = await start(tools);
  await createFolder(page, LONG);
  await pick(page, [file("Ein_sehr_langer_Dateiname_ohne_ein_einziges_Leerzeichen_2027.pdf", "x")]);
  await entry(page, "Ein_sehr_langer_Dateiname_ohne_ein_einziges_Leerzeichen_2027.pdf").waitFor();
  await page.route(/api\/files\/upload\?/, () => {});
  await pick(page, [file("Bühnenplan_Hauptbühne_mit_allen_Maßen.pdf", "y")]);
  await uploads(page).getByText("0 Bytes von").waitFor();
  await page.getByText("Diese Dateien liegen in diesem Browser").waitFor();
  await assertFitsPhone(page);
  await button(page, `Bearbeiten: ${LONG}`).click();
  await assertFitsPhone(page);
  await dialog(page).getByRole("button", { name: "Abbrechen" }).click();
  await openFolder(page, LONG);
  await assertFitsPhone(page);
}, { serve: serveApp, viewport: PHONE });
