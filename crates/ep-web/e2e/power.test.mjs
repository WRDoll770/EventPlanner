import assert from "node:assert/strict";
import { assertFitsPhone, button, createProject, scenario } from "./browser.mjs";
import { mvr, spots } from "./mvr.mjs";

const SAFETY = "Eine Elektrofachkraft muss den Plan prüfen.";

const closed = (page) => page.getByRole("dialog").waitFor({ state: "detached" });
const openPower = (page) => page.getByRole("link", { name: "Strom", exact: true }).click();
const circuit = (page, name) => page.locator(".circuit").filter({ has: page.getByText(name, { exact: true }) });

async function loadMvr(page, file) {
  await button(page, "MVR laden").click();
  await page.getByLabel("MVR-Datei").setInputFiles(file);
}

async function createFeed(page, { name, preset, amps, circuits }) {
  await button(page, "Neue Zuleitung").click();
  await page.getByLabel("Name", { exact: true }).fill(name);
  if (preset) await page.getByLabel("Anschluss", { exact: true }).selectOption(preset);
  if (amps) await page.getByLabel("Nennstrom in A").fill(amps);
  if (circuits) await page.getByLabel("Stromkreise je Phase").fill(circuits);
  await button(page, "Speichern").click();
  await closed(page);
}

async function createDevices(page, { name, trade = "Licht", watts = "", count = "1" }) {
  await button(page, "Geräte anlegen").click();
  await page.getByLabel("Gerätetyp", { exact: true }).fill(name);
  await page.getByLabel("Gewerk").selectOption(trade);
  await page.getByLabel("Leistung je Gerät in W").fill(watts);
  await page.getByLabel("Anzahl").fill(count);
  await button(page, "Speichern").click();
  await closed(page);
}

async function move(page, device, option) {
  await page.getByRole("button", { name: new RegExp(`^Umhängen: ${device}(,|$)`) }).first().click();
  await page.getByLabel("Stromkreis", { exact: true }).selectOption({ label: option });
  await button(page, "Speichern").click();
  await closed(page);
}

scenario("MVR laden, Leistung eintragen, verteilen, umhängen, neu laden", async ({ open }) => {
  const page = await open();
  await createProject(page, { name: "Winterklang" });
  await openPower(page);
  await loadMvr(page, mvr(spots(4)));
  await page.getByText("4 Geräte von 1 Gerätetyp gefunden. Bei 1 davon fehlt die Leistung.").waitFor();
  await button(page, "Übernehmen").click();
  await closed(page);

  // Ohne Leistung steht das Gerät deutlich in den Meldungen und in keiner Summe.
  await page.getByText("4 Geräte ohne gültige Wattzahl, fehlt in der Stromrechnung").waitFor();
  await page.getByText("Leistung fehlt. Diese Geräte sind in keiner Summe enthalten.").waitFor();
  assert.equal(await page.getByText(/je 0 W/).count(), 0);

  await page.getByRole("button", { name: /^Leistung eintragen: Muster Spot/ }).click();
  await page.getByLabel("Leistung je Gerät in W").fill("1.500");
  await button(page, "Speichern").click();
  await page.getByText("ohne Tausenderpunkt").waitFor();
  await page.getByLabel("Leistung je Gerät in W").fill("1500");
  await button(page, "Speichern").click();
  await closed(page);
  await page.getByText("4 Geräte, Licht, je 1500 W").waitFor();

  await createFeed(page, { name: "Bühne", preset: "CEE 63 A, Drehstrom" });
  await button(page, "Vorschlag berechnen").click();
  await page.getByText("Vorschlag gespeichert.").waitFor();
  assert.equal(await page.getByText("ohne Stromkreis").count(), 0);
  assert.equal(await page.locator(".chip").count(), 4);

  await page.getByText("Einzelne Geräte").click();
  await page.getByRole("button", { name: "Umhängen: Spot 2" }).last().click();
  const select = page.getByLabel("Stromkreis", { exact: true });
  const target = select.locator("option", { hasText: "Bühne L3.4" });
  await select.selectOption(await target.getAttribute("value"));
  await button(page, "Speichern").click();
  await closed(page);
  const moved = circuit(page, "L3.4").getByRole("button", { name: "Umhängen: Spot 2, von Hand gewählt" });
  await moved.waitFor();

  await page.reload();
  await moved.waitFor();
  await page.getByText("4 Geräte, Licht, je 1500 W").waitFor();
  assert.equal(await page.locator(".chip").count(), 4);

  // Ein neuer Vorschlag lässt es dort, und dieselbe Datei verdoppelt nichts.
  await button(page, "Vorschlag berechnen").click();
  await page.getByText(/^(Vorschlag gespeichert|Der Vorschlag ist derselbe wie bisher)\.$/).waitFor();
  await moved.waitFor();
  await loadMvr(page, mvr(spots(5)));
  await button(page, "Übernehmen").click();
  await page.getByText("1 Gerät übernommen. 4 waren schon da und bleiben, wie sie sind.").waitFor();
  await page.getByText("5 Geräte, Licht, je 1500 W").waitFor();
});

scenario("Überlastung sowie Ton und Licht am selben Stromkreis werden gemeldet", async ({ open }) => {
  const page = await open();
  await createProject(page, { name: "Gala" });
  await openPower(page);
  await createFeed(page, { name: "Saal", circuits: "2" });
  await createDevices(page, { name: "Fluter", watts: "1000", count: "2" });
  await createDevices(page, { name: "Aktivbox", trade: "Ton", watts: "500" });
  await button(page, "Vorschlag berechnen").click();
  await page.getByText("Vorschlag gespeichert.").waitFor();
  assert.equal(await page.getByText("am selben Stromkreis").count(), 0);

  await move(page, "Aktivbox 1", await optionFor(page, "Aktivbox 1", "Fluter 1"));
  await page.locator(".issue.warn", { hasText: "Licht und Ton am selben Stromkreis" }).waitFor();

  await page.getByRole("button", { name: "Bearbeiten: Fluter" }).click();
  await page.getByLabel("Leistung je Gerät in W").fill("3000");
  await button(page, "Speichern").click();
  await closed(page);
  await page.locator(".issue.error", { hasText: "Saal: L1 überlastet" }).waitFor();
  await page.locator(".meter.over").waitFor();
});

/** Wie der Stromkreis von `other` in der Auswahl für `device` heißt. */
async function optionFor(page, device, other) {
  const row = page.locator(".circuit").filter({ has: page.getByRole("button", { name: `Umhängen: ${other}` }) });
  const name = await row.locator(".circuit-head b").textContent();
  await page.getByRole("button", { name: `Umhängen: ${device}` }).first().click();
  const labels = await page.getByLabel("Stromkreis", { exact: true }).locator("option").allTextContents();
  await button(page, "Abbrechen").click();
  await closed(page);
  return labels.find((label) => label.includes(` ${name},`));
}

scenario("Annahmen ändern und ein Löschen erst nach Rückfrage", async ({ open }) => {
  const page = await open();
  await createProject(page, { name: "Messe" });
  await openPower(page);
  await createFeed(page, { name: "Halle" });
  await createDevices(page, { name: "Monitor", trade: "Video", watts: "100", count: "3" });
  await button(page, "Vorschlag berechnen").click();
  await page.getByText("Vorschlag gespeichert.").waitFor();

  await button(page, "Annahmen ändern").click();
  await page.getByLabel("Spannung gegen Neutralleiter in V").fill("400");
  await button(page, "Speichern").click();
  await page.getByText("Bitte gib eine Zahl von 100 bis 277 ein, ohne Tausenderpunkt.").waitFor();
  await page.getByLabel("Spannung gegen Neutralleiter in V").fill("230");
  await page.getByLabel("Reserve in %").fill("50");
  await button(page, "Speichern").click();
  await closed(page);
  await page.getByText("50 % Reserve").waitFor();
  await page.getByText("A von 8 A geplant").first().waitFor();

  await button(page, "Zuleitung bearbeiten: Halle").click();
  await button(page.getByRole("dialog"), "Löschen").click();
  await button(page, "Behalten").click();
  await button(page.getByRole("dialog"), "Löschen").click();
  await button(page, "Endgültig löschen").click();
  await closed(page);
  await page.getByText("3 Geräte ohne Stromkreis").waitFor();
  await button(page, "Bearbeiten: Monitor").click();
  await button(page.getByRole("dialog"), "Löschen").click();
  await page.getByText("3 Geräte dieses Typs verschwinden mit.").waitFor();
  await button(page, "Endgültig löschen").click();
  await page.getByText("Noch keine Geräte.").waitFor();
  await page.reload();
  await page.getByText("Noch keine Zuleitung").waitFor();
  await page.getByText("50 % Reserve").waitFor();
});

scenario("zwei Tabs überschreiben sich nicht unbemerkt", async ({ open }) => {
  const first = await open();
  await createProject(first, { name: "Gala" });
  await openPower(first);
  await createDevices(first, { name: "Spot", watts: "100" });
  const second = await open(new URL(first.url()).hash);

  await button(first, "Bearbeiten: Spot").click();
  await first.getByLabel("Leistung je Gerät in W").fill("200");
  await button(second, "Bearbeiten: Spot").click();
  await second.getByLabel("Leistung je Gerät in W").fill("300");
  await second.getByLabel("Gewerk").selectOption("Video");
  await button(second, "Speichern").click();
  await closed(second);

  await button(first, "Speichern").click();
  await first.getByText("inzwischen wurde etwas anderes eingetragen bei: Leistung.").waitFor();
  assert.equal(await first.getByLabel("Leistung je Gerät in W").inputValue(), "200");
  // Was die Person nicht angefasst hat, kommt vom anderen Tab.
  assert.equal(await first.getByLabel("Gewerk").inputValue(), "Video");
  await button(first, "Speichern").click();
  await closed(first);
  await second.getByText("1 Gerät, Video, je 200 W").waitFor();
});

scenario("falsche Dateien ändern nichts", async ({ open }) => {
  const page = await open();
  await createProject(page, { name: "Gala" });
  await openPower(page);
  await loadMvr(page, { name: "foto.mvr", mimeType: "", buffer: Buffer.from("kein Archiv") });
  await page.getByText("Die Datei ist kein lesbares ZIP-Archiv").waitFor();
  assert.equal(await button(page, "Übernehmen").isDisabled(), true);
  await page.getByLabel("MVR-Datei").setInputFiles(mvr(spots(0)));
  await page.getByText("In der Datei sind keine Geräte.").waitFor();
  await button(page, "Abbrechen").click();
  await page.getByText("Noch keine Geräte.").waitFor();
});

scenario("Stromplan auf dem Handy und ohne Netz, der Hinweis bleibt sichtbar", async ({ open, server, context }) => {
  const page = await open();
  await page.evaluate(() => navigator.serviceWorker.ready);
  await createProject(page, { name: "Winterklang" });
  await openPower(page);
  const safety = page.getByText(SAFETY);
  await safety.waitFor();
  await assertFitsPhone(page);

  await server.stop();
  await context.setOffline(true);
  await page.reload();
  await createFeed(page, { name: "Bühne", preset: "CEE 32 A, Drehstrom" });
  await button(page, "Geräte anlegen").click();
  await assertFitsPhone(page);
  await button(page, "Abbrechen").click();
  await createDevices(page, { name: "Aktivbox", trade: "Ton", watts: "800", count: "9" });
  await button(page, "Vorschlag berechnen").click();
  await page.getByText("Vorschlag gespeichert.").waitFor();
  await page.getByText("Einzelne Geräte").click();
  await assertFitsPhone(page);
  await page.evaluate(() => scrollTo(0, document.documentElement.scrollHeight));
  assert.ok(await page.evaluate(() => scrollY > 300));
  const { y } = await safety.boundingBox();
  assert.ok(y >= 0 && y < 100, `Hinweis bei ${y}`);
  await page.reload();
  await page.getByText("9 Geräte, Ton, je 800 W").waitFor();
}, { viewport: { width: 360, height: 640 } });
