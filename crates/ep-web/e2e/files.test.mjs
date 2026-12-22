// Klicktests für die Dateien im Projekt mit dem echten Server.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { assertFitsPhone, button, createAccount, createProject, grant, openProject, scenario, serveApp, setUp, signIn } from "./browser.mjs";

const PART = 1024 * 1024;
const LONG = "Ein ziemlich langer Name für einen Ordner mit Plänen";
const PHONE = { width: 390, height: 844 };
const allSent = (page) => page.getByText("Alles ist auf dem Server").waitFor();
const file = (name, content) => ({ name, mimeType: "application/octet-stream", buffer: Buffer.from(content) });
const pick = (page, files, name = "Dateien hochladen") =>
  page.locator(`input[type=file][aria-label="${name}"]`).setInputFiles(files);
const entry = (page, name) => page.locator(".rows > li").filter({ has: page.getByText(name, { exact: true }) });
const uploads = (page) => page.getByRole("list", { name: "Hochladen" }).getByRole("listitem");
const place = (page, name) => page.getByRole("heading", { level: 2, name, exact: true }).waitFor();
const dialog = (page) => page.getByRole("dialog");
const openFolder = async (page, name) => {
  await entry(page, name).getByRole("link").click();
  await place(page, name);
};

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
  const offsets = [];
  await page.route(/api\/files\/upload\?/, async (route) => {
    offsets.push(Number(new URL(route.request().url()).searchParams.get("offset")));
    if (offsets.length <= 2) await route.continue();
  });
  await pick(page, [file("Plan.pdf", plan)]);
  await uploads(page).getByText("2,1 MB von 3,1 MB").waitFor();
  await page.getByRole("progressbar", { name: "Hochladen: Plan.pdf" }).waitFor();
  assert.equal(await entry(page, "Plan.pdf").count(), 0);

  // Die Seite fragt nach, bevor sie mitten im Hochladen verschwindet.
  const asked = [];
  page.once("dialog", (question) => {
    asked.push(question.type());
    return question.accept();
  });
  await page.reload();
  assert.deepEqual(asked, ["beforeunload"]);
  await page.unrouteAll({ behavior: "ignoreErrors" });
  await place(page, "Dateien");
  await allSent(page);
  assert.equal(await uploads(page).count(), 0);

  const resumed = [];
  page.on("request", (request) => {
    const offset = new URL(request.url()).searchParams.get("offset");
    if (offset) resumed.push(Number(offset));
  });
  await pick(page, [file("Plan.pdf", plan)]);
  await entry(page, "Plan.pdf").waitFor();
  assert.deepEqual(resumed, [2 * PART, 3 * PART]);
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
  assert.ok(await button(page, "Dateien hochladen").isDisabled());
  await createFolder(page, "Ton");
  isHeld = false;
  await tools.server.restart();
  await entry(page, "Licht.txt").waitFor({ timeout: 60_000 });
  assert.equal(await entry(page, "Falsch.txt").count(), 0);
  assert.ok((await download(page, "Licht.txt")).equals(plan));
}, { serve: serveApp });

scenario("Gleicher Name: neue Fassung oder beide behalten", async (tools) => {
  const page = await start(tools);
  await pick(page, [file("Plan.txt", "eins")]);
  await entry(page, "Plan.txt").getByText("4 Bytes").waitFor();
  await pick(page, [file("Plan.txt", "zweite")]);
  await uploads(page).getByText("Hier gibt es schon eine Datei „Plan.txt“.").waitFor();
  await button(page, "Als neue Fassung: Plan.txt").click();
  await entry(page, "Plan.txt").getByText("6 Bytes").waitFor();
  assert.equal((await download(page, "Plan.txt")).toString(), "zweite");

  await pick(page, [file("Plan.txt", "daneben")]);
  await button(page, "Beide behalten: Plan.txt").click();
  await entry(page, "Plan.txt").nth(1).waitFor();

  // Eine Fassung darf anders heißen, die Datei behält ihren Namen.
  await pick(page, [file("Ton.txt", "a")]);
  await entry(page, "Ton.txt").waitFor();
  await pick(page, file("Ton neu.txt", "neuer Ton"), "Neue Fassung: Ton.txt");
  await entry(page, "Ton.txt").getByText("9 Bytes").waitFor();
  assert.equal((await download(page, "Ton.txt")).toString(), "neuer Ton");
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
  await pick(page, file("Plan.txt", "von hier"), "Neue Fassung: Plan.txt");
  await uploads(page).getByText("0 Bytes von 8 Bytes").waitFor();
  await pick(other, file("Plan.txt", "von dort drüben"), "Neue Fassung: Plan.txt");
  await entry(page, "Plan.txt").getByText("16 Bytes").waitFor();
  release();
  await uploads(page).getByText("Inzwischen hat jemand anderes eine neue Fassung hochgeladen.").waitFor();
  await button(page, "Als eigene Datei: Plan.txt").click();
  await entry(page, "Plan.txt").nth(1).waitFor();
  await entry(page, "Plan.txt").filter({ hasText: "16 Bytes" }).waitFor();
  await entry(page, "Plan.txt").filter({ hasText: "8 Bytes" }).waitFor();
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
  await grant(page, "Alex", "edit_projects");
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

scenario("Dateien passen aufs Handy", async (tools) => {
  const page = await start(tools);
  await createFolder(page, LONG);
  await pick(page, [file("Ein_sehr_langer_Dateiname_ohne_ein_einziges_Leerzeichen_2027.pdf", "x")]);
  await entry(page, "Ein_sehr_langer_Dateiname_ohne_ein_einziges_Leerzeichen_2027.pdf").waitFor();
  await page.route(/api\/files\/upload\?/, () => {});
  await pick(page, [file("Bühnenplan_Hauptbühne_mit_allen_Maßen.pdf", "y")]);
  await uploads(page).getByText("0 Bytes von").waitFor();
  await assertFitsPhone(page);
  await button(page, `Bearbeiten: ${LONG}`).click();
  await assertFitsPhone(page);
  await dialog(page).getByRole("button", { name: "Abbrechen" }).click();
  await openFolder(page, LONG);
  await assertFitsPhone(page);
}, { serve: serveApp, viewport: PHONE });
