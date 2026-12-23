// Klicktests für die gemeinsame GDTF-Ablage mit dem echten Server. Alle Geräte sind erfunden.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { assertFitsPhone, button, createAccount, grant, heading, nav, scenario, serveApp, setUp, signIn } from "./browser.mjs";
import { zip } from "./mvr.mjs";

const PHONE = { width: 390, height: 844 };
const SPOT = "CC000000-0000-0000-0000-000000000001";
const FAN = "CC000000-0000-0000-0000-000000000002";

function gdtf({ name = "Spot 1", id = SPOT, revision = "Erste Fassung", modes = { Basic: "1,2", Extended: "1,2,3" } } = {}) {
  const list = Object.entries(modes).map(([mode, offset]) => `<DMXMode Name="${mode}" Geometry="Body"><DMXChannels>
    <DMXChannel DMXBreak="1" Geometry="Body" Offset="${offset}"/></DMXChannels></DMXMode>`);
  const xml = `<?xml version="1.0"?><GDTF DataVersion="1.2"><FixtureType Name="${name}" Manufacturer="Beispiel" FixtureTypeID="${id}">
    <Geometries><Geometry Name="Body"/></Geometries><DMXModes>${list.join("")}</DMXModes>
    <Revisions><Revision Text="${revision}" Date="2026-01-01T00:00:00"/></Revisions></FixtureType></GDTF>`;
  return zip({ "description.xml": xml });
}

const file = (name, buffer) => ({ name, mimeType: "application/octet-stream", buffer });
const pick = (page, ...files) => page.locator('input[type=file][aria-label="GDTF-Dateien hochladen"]').setInputFiles(files);
const uploads = (page) => page.getByRole("list", { name: "Hochladen" }).getByRole("listitem");
const fixture = (page, name) => page.locator(".fixtures > li").filter({ has: page.getByRole("heading", { name, exact: true }) });
const newest = (page, title) => page.getByRole("list", { name: `Neueste Fassung von ${title}` });
const dialog = (page) => page.getByRole("dialog");
const saveLink = (page, name) => page.getByRole("link", { name: `Herunterladen: ${name}` });

async function openLibrary(page) {
  await nav(page, "GDTF");
  await heading(page, "GDTF").waitFor();
}

async function download(page, name) {
  const [started] = await Promise.all([page.waitForEvent("download"), saveLink(page, name).click()]);
  return { name: started.suggestedFilename(), content: await readFile(await started.path()) };
}

/** Kim ist als Admin angemeldet und steht in der Ablage. */
async function start({ open, server }) {
  const page = await open();
  await setUp(page, server);
  await openLibrary(page);
  return page;
}

scenario("Hochladen, neue Fassung, ältere laden, doppelte und ungültige Dateien", async (tools) => {
  const page = await start(tools);
  await page.getByRole("heading", { name: "Noch keine Datei" }).waitFor();
  const first = gdtf();
  await pick(page, file("spot.gdtf", first));
  await newest(page, "Beispiel Spot 1").getByText("Erste Fassung").waitFor();
  const spot = fixture(page, "Beispiel Spot 1");
  await spot.getByText("2 DMX-Modi").click();
  await spot.getByText("Extended, 3 Kanäle").waitFor();
  const saved = await download(page, "Beispiel Spot 1, Erste Fassung");
  assert.equal(saved.name, "Beispiel@Spot 1@Erste Fassung.gdtf");
  assert.ok(saved.content.equals(first));

  await pick(page, file("spot-neu.gdtf", gdtf({ revision: "Zweite Fassung" })));
  await newest(page, "Beispiel Spot 1").getByText("Zweite Fassung").waitFor();
  assert.equal(await page.locator(".fixtures > li").count(), 1);
  await spot.getByText("1 ältere Fassung").click();
  assert.ok((await download(page, "Beispiel Spot 1, Erste Fassung")).content.equals(first));

  // Ab hier darf nichts mehr zum Server gehen.
  const sent = [];
  page.on("request", (request) => request.url().includes("api/files/upload") && sent.push(request.url()));
  await pick(page, file("kopie.gdtf", first), file("kaputt.gdtf", Buffer.from("kein Archiv")), file("leer.gdtf", zip({ "x.txt": "x" })));
  await uploads(page).getByText("Diese Datei gibt es schon in der Ablage, bei „Beispiel Spot 1“.").waitFor();
  await uploads(page).getByText("Das ist keine GDTF-Datei, es fehlt die „description.xml“ darin.").waitFor();
  assert.equal(await uploads(page).getByText(/^Nicht hochgeladen\./).count(), 2);
  for (const name of ["kopie", "kaputt", "leer"]) await button(page, `Schließen: ${name}.gdtf`).click();
  await uploads(page).first().waitFor({ state: "detached" });
  assert.deepEqual(sent, []);
}, { serve: serveApp });

scenario("Suchen nach Hersteller, Gerät und Modus", async (tools) => {
  const page = await start(tools);
  await pick(page, file("a.gdtf", gdtf()), file("b.gdtf", gdtf({ name: "Lüfter", id: FAN, modes: { Drehzahl: "1" } })));
  await fixture(page, "Beispiel Spot 1").waitFor();
  await fixture(page, "Beispiel Lüfter").waitFor();
  const search = page.getByRole("searchbox", { name: "GDTF-Dateien durchsuchen" });
  await search.fill("drehzahl");
  await fixture(page, "Beispiel Spot 1").waitFor({ state: "detached" });
  await fixture(page, "Beispiel Lüfter").waitFor();
  await search.fill("beispiel spot");
  await fixture(page, "Beispiel Spot 1").waitFor();
  await search.fill("gibt es nicht");
  await page.getByText("Kein Gerät passt dazu.").waitFor();
}, { serve: serveApp });

scenario("Andere sehen die Datei, jedes Recht einzeln, Löschen und Wiederherstellen", async (tools) => {
  const page = await start(tools);
  await createAccount(page, "Alex");
  await pick(page, file("spot.gdtf", gdtf()));
  await fixture(page, "Beispiel Spot 1").waitFor();

  const alex = await (await tools.anotherBrowser()).open();
  await signIn(alex, "Alex");
  await openLibrary(alex);
  const name = "Beispiel Spot 1, Erste Fassung";
  await saveLink(alex, name).waitFor();
  await alex.getByText("Zum Ändern fehlt dir das Recht „GDTF-Ablage schreiben“.").waitFor();
  assert.equal(await button(alex, "GDTF-Dateien hochladen").count(), 0);
  assert.equal(await button(alex, `Löschen: ${name}`).count(), 0);

  await button(page, `Löschen: ${name}`).click();
  await dialog(page).getByText("Die Fassung „Erste Fassung“ verschwindet für alle aus der Ablage.").waitFor();
  await dialog(page).getByRole("button", { name: "Löschen" }).click();
  await alex.getByRole("heading", { name: "Noch keine Datei" }).waitFor();
  await nav(alex, "Gelöschtes");
  await alex.getByText(/^GDTF-Datei „Erste Fassung“/).waitFor();
  assert.equal(await button(alex, "Wiederherstellen: Beispiel Spot 1").count(), 0);
  await nav(page, "Gelöschtes");
  await button(page, "Wiederherstellen: Beispiel Spot 1").click();
  await openLibrary(alex);
  await saveLink(alex, name).waitFor();

  await grant(page, "Alex", "download_files", false);
  await alex.reload();
  await alex.getByText("Zum Herunterladen fehlt dir das Recht „Dateien herunterladen“.").waitFor();
  assert.equal(await saveLink(alex, name).count(), 0);
}, { serve: serveApp });

scenario("Dieselbe Datei nach dem Löschen noch einmal hochgeladen ist wieder da", async (tools) => {
  const page = await start(tools);
  await pick(page, file("spot.gdtf", gdtf()));
  await button(page, "Löschen: Beispiel Spot 1, Erste Fassung").click();
  await dialog(page).getByRole("button", { name: "Löschen" }).click();
  await page.getByRole("heading", { name: "Noch keine Datei" }).waitFor();
  await pick(page, file("spot.gdtf", gdtf()));
  await saveLink(page, "Beispiel Spot 1, Erste Fassung").waitFor();
}, { serve: serveApp });

scenario("GDTF-Ablage auf dem Handy und ohne Verbindung", async (tools) => {
  const page = await start(tools);
  const name = "Ein ziemlich langer Gerätename mit vielen Wörtern und Zusätzen";
  await pick(page, file("a.gdtf", gdtf({ name })), file("kaputt.gdtf", Buffer.from("x")));
  await uploads(page).getByText(/^Nicht hochgeladen\./).waitFor();
  await pick(page, file("b.gdtf", gdtf({ name, revision: "Zweite" })));
  const long = fixture(page, `Beispiel ${name}`);
  await long.getByText("1 ältere Fassung").click();
  await long.getByText("2 DMX-Modi").click();
  await assertFitsPhone(page);
  await saveLink(page, `Beispiel ${name}, Zweite`).waitFor();

  await tools.context.setOffline(true);
  await page.getByText(/^Du bist offline\. Hoch- und Herunterladen/).waitFor();
  assert.ok(await button(page, "GDTF-Dateien hochladen").isDisabled());
  assert.ok(await button(page, `Herunterladen: Beispiel ${name}, Zweite`).isDisabled());
  await page.getByRole("searchbox").fill("gerätename");
  await long.waitFor();
  await assertFitsPhone(page);
  await tools.context.setOffline(false);
  await saveLink(page, `Beispiel ${name}, Zweite`).waitFor();
}, { serve: serveApp, viewport: PHONE });
