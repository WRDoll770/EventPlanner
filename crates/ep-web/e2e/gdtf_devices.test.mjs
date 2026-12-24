// Klicktests für Geräte aus GDTF-Dateien im Strom- und DMX-Planer. Alle Geräte sind erfunden.
import assert from "node:assert/strict";
import { assertFitsPhone, button, createProject, scenario } from "./browser.mjs";
import { mvr, spots, zip } from "./mvr.mjs";

const PHONE = { width: 390, height: 844 };
const UNKNOWN_POWER = "Leistung fehlt. Diese Geräte sind in keiner Summe enthalten.";

const file = (name, buffer) => ({ name, mimeType: "application/octet-stream", buffer });

/** Eine GDTF-Datei. `power` steht am Stromanschluss, `lamp` an der Lichtquelle. */
function gdtf({ name = "Strahler", modes = { Basic: 16, Extended: 24 }, power = "", lamp = "" } = {}) {
  const list = Object.entries(modes).map(([mode, last]) => `<DMXMode Name="${mode}" Geometry="Body"><DMXChannels>
    <DMXChannel DMXBreak="1" Geometry="Body" Offset="${last}"/></DMXChannels></DMXMode>`);
  const plug = power && `<WiringObject Name="Strom" SignalType="Power" ComponentType="Consumer" ${power}/>`;
  const beam = lamp && `<Beam Name="Licht" PowerConsumption="${lamp}"/>`;
  return file("strahler.gdtf", zip({
    "description.xml": `<?xml version="1.0"?><GDTF DataVersion="1.2"><FixtureType Name="${name}" Manufacturer="Beispiel">
      <Geometries><Geometry Name="Body">${plug}${beam}</Geometry></Geometries><DMXModes>${list.join("")}</DMXModes></FixtureType></GDTF>`,
  }));
}

const POWER = 'ElectricalPayLoad="450" CosPhi="0.95"';
const dialog = (page) => page.getByRole("dialog");
const closed = (page) => dialog(page).waitFor({ state: "detached" });
const openArea = (page, name) => page.getByRole("link", { name, exact: true }).click();

async function choose(page, chosen) {
  await button(page, "GDTF laden").click();
  await page.getByLabel("GDTF-Datei").setInputFiles(chosen);
}

async function add(page, { mode, count }) {
  if (mode) await page.getByLabel("DMX-Modus").selectOption({ label: mode });
  await page.getByLabel("Anzahl").fill(count);
  await button(page, "Anlegen").click();
  await closed(page);
}

scenario("GDTF laden, Modus wählen, drei Geräte, nach dem Neuladen ist alles da", async ({ open }) => {
  const page = await open();
  await createProject(page, { name: "Winterklang" });
  await openArea(page, "Strom");
  await choose(page, gdtf({ power: POWER }));

  // Bei zwei Modi wählt die Person, sonst passiert nichts.
  await button(page, "Anlegen").click();
  await dialog(page).getByText("Bitte wähle den DMX-Modus.").waitFor();
  await page.getByLabel("DMX-Modus").selectOption({ label: "Extended, 24 Kanäle" });
  await page.getByText("Beispiel Strahler, Extended: je Gerät 24 DMX-Kanäle, 450 W, Leistungsfaktor 0,95.").waitFor();
  await page.getByLabel("Anzahl").fill("0");
  await button(page, "Anlegen").click();
  await dialog(page).getByText("Bitte gib eine ganze Zahl von 1 bis 500 ein.").waitFor();
  await add(page, { count: "3" });
  await page.getByText("3 Geräte angelegt.").waitFor();

  const check = async () => {
    await page.getByText("3 Geräte, Licht, je 450 W").waitFor();
    await button(page, "Bearbeiten: Beispiel Strahler, Extended").click();
    assert.equal(await page.getByLabel("Leistungsfaktor, falls bekannt").inputValue(), "0,95");
    assert.equal(await page.getByLabel("DMX-Kanäle je Gerät").inputValue(), "24");
    await button(page, "Abbrechen").click();
    await closed(page);
  };
  await check();
  await page.reload();
  await check();
  await page.getByText("Einzelne Geräte").click();
  for (const number of [1, 2, 3]) await button(page, `Umhängen: Beispiel Strahler ${number}`).waitFor();

  // Dieselbe Datei im DMX-Planer: Der Gerätetyp bleibt einer.
  await openArea(page, "DMX");
  await choose(page, gdtf({ power: POWER }));
  await page.getByLabel("DMX-Modus").selectOption({ label: "Extended, 24 Kanäle" });
  await page.getByText("Diesen Gerätetyp gibt es im Projekt schon, seine Angaben bleiben.").waitFor();
  await add(page, { count: "2" });
  await page.getByText("5 Geräte, 24 DMX-Kanäle").waitFor();
});

scenario("Ohne Leistungsangabe sagt das Fenster es und rechnet nicht mit 0 W", async ({ open }) => {
  const page = await open();
  await createProject(page, { name: "Gala" });
  await openArea(page, "Strom");
  await choose(page, gdtf({ modes: { Standard: 8 } }));
  // Ein einziger Modus ist schon gewählt.
  await page.getByText("Beispiel Strahler, Standard: je Gerät 8 DMX-Kanäle, Leistung unbekannt.").waitFor();
  await dialog(page).getByText(/^Die Leistung fehlt in der Datei\./).waitFor();

  // Eine andere Datei ersetzt die erste ganz. 1000 W je Lichtquelle ist nur die Vorgabe der Norm.
  await page.getByLabel("GDTF-Datei").setInputFiles(gdtf({ name: "Fluter", modes: { Standard: 4 }, lamp: "1000" }));
  await dialog(page).getByText(/nur der Vorgabewert der GDTF-Norm von 1000 W/).waitFor();
  await add(page, { count: "2" });
  await page.getByText(UNKNOWN_POWER).waitFor();
  await page.getByText("2 Geräte ohne gültige Wattzahl, fehlt in der Stromrechnung").waitFor();
  assert.equal(await page.getByText(/je 0 W/).count(), 0);
  assert.equal(await page.getByText("Beispiel Strahler").count(), 0);
  await button(page, "Leistung eintragen: Beispiel Fluter, Standard").waitFor();
});

scenario("Ungültige GDTF-Dateien nennen den Grund und ändern nichts", async ({ open }) => {
  const page = await open();
  await createProject(page, { name: "Messe" });
  await openArea(page, "Strom");
  await choose(page, file("foto.gdtf", Buffer.from("kein Archiv")));
  const problem = dialog(page).locator("#gdtf-file-error");
  await problem.filter({ hasText: /\S/ }).waitFor();
  assert.ok(await button(page, "Anlegen").isDisabled());
  assert.equal(await page.getByLabel("DMX-Modus").count(), 0);

  await page.getByLabel("GDTF-Datei").setInputFiles(file("leer.gdtf", zip({ "x.txt": "x" })));
  await problem.getByText("Das ist keine GDTF-Datei, es fehlt die „description.xml“ darin.").waitFor();
  await page.getByLabel("GDTF-Datei").setInputFiles(gdtf({ modes: {} }));
  await problem.getByText("Die GDTF-Datei enthält keinen DMX-Modus").waitFor();
  assert.ok(await button(page, "Anlegen").isDisabled());
  await button(page, "Abbrechen").click();
  await closed(page);
  await page.getByText("Noch keine Geräte.").waitFor();

  await button(page, "MVR laden").click();
  await page.getByText("Showfiles der grandMA3 lassen sich nicht lesen.").waitFor();
  await page.getByLabel("MVR-Datei").setInputFiles(mvr(spots(1)));
  await page.getByText("1 Gerät von 1 Gerätetyp gefunden.").waitFor();
});

scenario("GDTF laden auf dem Handy und ohne Verbindung", async ({ open, server, context }) => {
  const page = await open();
  await page.evaluate(() => navigator.serviceWorker.ready);
  await createProject(page, { name: "Winterklang" });
  await server.stop();
  await context.setOffline(true);
  await page.reload();
  await openArea(page, "DMX");
  await page.getByText("Lade eine MVR- oder GDTF-Datei, oder leg Geräte und Nodes von Hand an.").waitFor();
  await assertFitsPhone(page);
  const long = "Ein ziemlich langer Gerätename mit vielen Wörtern und Zusätzen";
  await choose(page, gdtf({ name: long, modes: { "Ein ebenso langer Name für einen Modus mit allen Kanälen": 40, Kurz: 1 } }));
  await page.getByLabel("DMX-Modus").selectOption({ index: 1 });
  await dialog(page).getByText(/40 DMX-Kanäle, Leistung unbekannt/).waitFor();
  await assertFitsPhone(page);
  await add(page, { mode: "Kurz, 1 Kanal", count: "3" });
  await page.getByText("3 Geräte, 1 DMX-Kanäle").waitFor();
  await openArea(page, "Strom");
  await page.getByText(UNKNOWN_POWER).waitFor();
  await assertFitsPhone(page);
  await button(page, "MVR laden").click();
  await assertFitsPhone(page);
}, { viewport: PHONE });
