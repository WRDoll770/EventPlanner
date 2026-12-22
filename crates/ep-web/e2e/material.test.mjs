import assert from "node:assert/strict";
import { assertFitsPhone, button, createProject, createStock, heading, nav, openProject, plan, scenario } from "./browser.mjs";

scenario("Überbuchung nennt beide Projekte", async ({ open }) => {
  const page = await open();
  await createStock(page, { title: "LED Spot", quantity: 10, place: "Regal 1" });
  await nav(page, "Projekte");
  await createProject(page, { name: "Winterklang", first: "2027-01-14", last: "2027-01-18" });
  await plan(page, "LED Spot", 6);
  await nav(page, "Projekte");
  await createProject(page, { name: "Gala", first: "2027-01-18", last: "2027-01-19" });

  // Schon beim Eintippen sichtbar, aber erlaubt.
  await button(page, "Material einplanen").click();
  const dialog = page.getByRole("dialog");
  await dialog.getByText("4 frei").waitFor();
  await dialog.getByLabel("LED Spot").fill("7");
  await dialog.getByText("Damit 3 zu wenig, auch gebraucht für Winterklang").waitFor();
  await button(page, "Einplanen").click();
  await page.getByText("3 zu wenig, auch gebraucht für Winterklang").waitFor();

  await nav(page, "Material");
  await page.getByText("Überbucht: 3 zu wenig für Winterklang und Gala").waitFor();
  await page.getByRole("link", { name: /LED Spot/ }).click();
  await page.getByText("Überbucht: 3 zu wenig für Winterklang und Gala").waitFor();

  // Weniger einplanen behebt es.
  await page.getByRole("link", { name: /Gala/ }).click();
  await button(page, "Menge ändern: LED Spot").click();
  await page.getByLabel("Stückzahl").fill("4");
  await button(page, "Speichern").click();
  await page.getByText("zu wenig").waitFor({ state: "detached" });
});

scenario("Packliste auf dem Handy abhaken, auch ohne Netz", async ({ open, server, context }) => {
  const page = await open();
  await page.evaluate(() => navigator.serviceWorker.ready);
  await createStock(page, { title: "Hazer", quantity: 2, place: "Regal 4", specifics: "Fluid getrennt" });
  await createStock(page, { title: "LED Spot", quantity: 10, place: "Regal 1" });
  await assertFitsPhone(page);
  await nav(page, "Projekte");
  await createProject(page, { name: "Winterklang" });
  await button(page, "Material einplanen").click();
  await page.getByRole("dialog").getByLabel("Hazer").fill("1");
  await page.getByRole("dialog").getByLabel("LED Spot").fill("6");
  await assertFitsPhone(page);
  await button(page, "Einplanen").click();
  await page.getByText("0 von 2 gepackt").waitFor();
  assert.deepEqual(await page.locator("h2.place").allTextContents(), ["Regal 1", "Regal 4"]);
  await assertFitsPhone(page);

  await server.stop();
  await context.setOffline(true);
  // Tippen auf den Text genügt.
  await page.getByText("Fluid getrennt").tap();
  await page.getByText("1 von 2 gepackt").waitFor();
  await page.reload();
  await page.getByText("1 von 2 gepackt").waitFor();
  assert.equal(await page.getByRole("checkbox", { name: /Hazer/ }).isChecked(), true);

  // Zurück kommt nur, was gepackt war.
  await page.getByText("Zurückbringen").tap();
  await page.getByText("0 von 1 zurück im Lager").waitFor();
  assert.equal(await page.getByRole("checkbox").count(), 1);
  await page.getByRole("checkbox", { name: /Hazer/ }).tap();
  await page.getByText("1 von 1 zurück im Lager").waitFor();
  await assertFitsPhone(page);
}, { viewport: { width: 360, height: 640 }, hasTouch: true, isMobile: true });

scenario("noch einmal einplanen erhöht die Menge, herunternehmen entfernt sie", async ({ open }) => {
  const page = await open();
  await createStock(page, { title: "Kabel", quantity: 50 });
  await nav(page, "Projekte");
  await createProject(page, { name: "Gala" });
  await plan(page, "Kabel", 5);
  const box = page.getByRole("checkbox", { name: /Kabel/ });
  await box.focus();
  await page.keyboard.press("Space");
  await page.getByText("1 von 1 gepackt").waitFor();
  assert.equal(await box.evaluate((input) => input === document.activeElement), true);
  await plan(page, "Kabel", 3);
  await page.getByText("0 von 1 gepackt").waitFor();
  await page.locator(".check .amount").getByText("8", { exact: true }).waitFor();
  await button(page, "Menge ändern: Kabel").click();
  await button(page, "Von der Liste nehmen").click();
  await page.getByText("Die Packliste ist leer").waitFor();
});

scenario("scheitert das Speichern, springt der Haken zurück", async ({ open }) => {
  const page = await open();
  await createStock(page, { title: "Kabel", quantity: 50 });
  await nav(page, "Projekte");
  await createProject(page, { name: "Gala" });
  await plan(page, "Kabel", 5);
  await page.evaluate(() => {
    IDBObjectStore.prototype.add = () => { throw new DOMException("voll", "QuotaExceededError"); };
  });
  const box = page.getByRole("checkbox", { name: /Kabel/ });
  await box.click();
  await page.getByText("Haken nicht gespeichert.").waitFor();
  assert.equal(await box.isChecked(), false);
  await button(page, "Schließen").click();
  await page.getByText("0 von 1 gepackt").waitFor();
});

scenario("Material suchen, filtern, falsche Mengen und Löschen", async ({ open }) => {
  const page = await open();
  await createStock(page, { title: "Hazer", quantity: 2, place: "Regal 4" });
  await createStock(page, { title: "LED Spot", quantity: 10, place: "Regal 1" });
  const row = (name) => page.getByRole("main").getByRole("link", { name });
  await page.getByLabel("Nach Standort filtern").selectOption("Regal 4");
  await row(/LED Spot/).waitFor({ state: "detached" });
  await row(/Hazer/).waitFor();
  await page.getByLabel("Nach Standort filtern").selectOption("");
  await page.getByLabel("Material suchen").fill("spot regal");
  await row(/Hazer/).waitFor({ state: "detached" });
  await row(/LED Spot/).click();

  await button(page, "Bearbeiten").click();
  for (const wrong of ["0", "2,5", "", "viele"]) {
    await page.getByLabel("Stückzahl").fill(wrong);
    await button(page, "Speichern").click();
    await page.getByText("Bitte gib eine ganze Zahl von 1 bis 1000000 ein.").waitFor();
  }
  await page.getByLabel("Stückzahl").fill("12");
  await button(page, "Speichern").click();
  await page.getByRole("definition").getByText("12", { exact: true }).waitFor();

  await nav(page, "Projekte");
  await createProject(page, { name: "Gala" });
  await button(page, "Material einplanen").click();
  await page.getByRole("dialog").getByLabel("LED Spot").fill("viele");
  await button(page, "Einplanen").click();
  await page.getByText("LED Spot: Bitte gib eine ganze Zahl").waitFor();
  await page.getByRole("dialog").getByLabel("LED Spot").fill("1");
  await button(page, "Einplanen").click();
  await page.getByText("0 von 1 gepackt").waitFor();

  await nav(page, "Material");
  await row(/LED Spot/).click();
  await button(page, "Löschen").click();
  await page.getByText("Es steht noch auf 1 Packliste").waitFor();
  await page.getByRole("dialog").getByRole("button", { name: "Löschen" }).click();
  await heading(page, "Material").waitFor();
  await openProject(page, "Gala");
  await page.getByRole("link", { name: "Packliste", exact: true }).click();
  await page.getByRole("heading", { name: "Gelöschtes Material" }).waitFor();
});

const inDays = (days) => {
  const date = new Date();
  date.setDate(date.getDate() + days);
  return [date.getFullYear(), date.getMonth() + 1, date.getDate()].map((part) => String(part).padStart(2, "0")).join("-");
};

/** Öffnet die Seite eines Materials. */
async function openStock(page, title) {
  await nav(page, "Material");
  await page.getByRole("main").getByRole("link", { name: new RegExp(title) }).click();
  await heading(page, title).waitFor();
}

async function addUnit(page, { serial = "", due = "", defective = false, note = "" }) {
  await button(page, "Gerät erfassen").click();
  await page.getByLabel("Seriennummer").fill(serial);
  await page.getByLabel("Nächste fällige Prüfung").fill(due);
  await page.getByRole("checkbox", { name: /Defekt/ }).setChecked(defective);
  await page.getByLabel("Bemerkung").fill(note);
  await button(page, "Speichern").click();
  await page.getByRole("dialog").waitFor({ state: "detached" });
}

scenario("ein defektes Gerät senkt die freie Menge um eins", async ({ open }) => {
  const page = await open();
  await createStock(page, { title: "LED Spot", quantity: 10 });
  await nav(page, "Projekte");
  await createProject(page, { name: "Gala" });
  const free = async (text) => {
    await openProject(page, "Gala");
    await button(page, "Material einplanen").click();
    await page.getByRole("dialog").getByText(text, { exact: true }).waitFor();
    await page.keyboard.press("Escape");
    await page.getByRole("dialog").waitFor({ state: "detached" });
  };
  await openStock(page, "LED Spot");
  await addUnit(page, { serial: "BEISPIEL-1" });
  await free("10 frei");

  await openStock(page, "LED Spot");
  await button(page, "Gerät bearbeiten: BEISPIEL-1").click();
  await page.getByText("Zählt nicht als verfügbar").click();
  await button(page, "Speichern").click();
  await page.getByText("1 defekt, 9 nutzbar").waitFor();
  await free("9 frei");

  // In der Liste steht weiter nur das Material, nicht das Gerät.
  await nav(page, "Material");
  await heading(page, "Material").waitFor();
  assert.equal(await page.locator("main .row").count(), 1);

  await openStock(page, "LED Spot");
  await button(page, "Gerät bearbeiten: BEISPIEL-1").click();
  const remove = page.getByRole("dialog").getByRole("button", { name: "Löschen" });
  await remove.click();
  await page.getByText("Die Stückzahl des Materials bleibt gleich.").waitFor();
  await remove.click();
  await page.getByText("Nur nötig, wenn du Seriennummern").waitFor();
  await heading(page, "LED Spot").waitFor();
  await free("10 frei");
});

scenario("fällige Prüfungen fallen auf, auch auf dem Handy", async ({ open }) => {
  const page = await open();
  await createStock(page, { title: "Kettenzug", quantity: 3 });
  await openStock(page, "Kettenzug");
  await addUnit(page, { serial: "BEISPIEL-1", due: inDays(-1) });
  await addUnit(page, { serial: "BEISPIEL-2", due: inDays(30) });
  await addUnit(page, { due: inDays(0), note: "Ohne Schild, blaue Kette" });
  // Defekte Geräte sind nicht im Einsatz.
  await addUnit(page, { serial: "BEISPIEL-4", due: inDays(-9), defective: true });
  await page.getByText("Prüfung fällig bei 2 Geräten").waitFor();
  assert.equal(await page.getByText(/überfällig/).count(), 1);
  assert.equal(await page.getByText(/also heute/).count(), 1);
  await page.getByText("Hier sind 4 Geräte erfasst, die Stückzahl ist aber nur 3.").waitFor();
  await assertFitsPhone(page);

  await button(page, "Gerät bearbeiten: Ohne Schild, blaue Kette").click();
  await assertFitsPhone(page);
  await page.getByLabel("Nächste fällige Prüfung").fill(inDays(365));
  await button(page, "Speichern").click();
  await page.getByText("Prüfung fällig bei 1 Gerät", { exact: true }).waitFor();
}, { viewport: { width: 360, height: 640 }, hasTouch: true, isMobile: true });

scenario("falsche Angaben zu einem Gerät und zwei Tabs", async ({ open }) => {
  const page = await open();
  await createStock(page, { title: "Hazer", quantity: 2 });
  await openStock(page, "Hazer");
  await button(page, "Gerät erfassen").click();
  const dialog = page.getByRole("dialog");
  await button(page, "Speichern").click();
  await dialog.getByText("Bitte gib eine Seriennummer ein.").waitFor();
  await page.getByLabel("Seriennummer").fill("BEISPIEL-1");
  // Ein halbes Datum meldet der Browser als leer. Es darf nicht still verschwinden.
  await page.getByLabel("Nächste fällige Prüfung").focus();
  await page.keyboard.type("12");
  await button(page, "Speichern").click();
  await dialog.getByText("Bitte gib das ganze Datum ein oder lass das Feld leer.").waitFor();
  await page.getByLabel("Nächste fällige Prüfung").fill("2027-05-01");
  await button(page, "Speichern").click();
  await dialog.waitFor({ state: "detached" });

  const other = await open(new URL(page.url()).hash);
  for (const tab of [page, other]) await button(tab, "Gerät bearbeiten: BEISPIEL-1").click();
  await other.getByLabel("Nächste fällige Prüfung").fill("2028-05-01");
  await button(other, "Speichern").click();
  await other.getByRole("dialog").waitFor({ state: "detached" });
  await page.getByLabel("Nächste fällige Prüfung").fill("2029-05-01");
  await button(page, "Speichern").click();
  await dialog.getByText("Nächste fällige Prüfung: „1. Mai 2028“").waitFor();
  await button(page, "Speichern").click();
  await other.getByText("Nächste fällige Prüfung: 1. Mai 2029").waitFor();
});

scenario("Verlauf eines Geräts, Zurückholen nur mit Seriennummer oder Bemerkung, auch ohne Netz", async ({ open, context }) => {
  const page = await open();
  await page.evaluate(() => navigator.serviceWorker.ready);
  await createStock(page, { title: "Hazer", quantity: 2 });
  await openStock(page, "Hazer");
  await context.setOffline(true);
  await addUnit(page, { note: "Delle am Bügel", due: "2027-05-01" });
  const change = async (name, values) => {
    await button(page, `Gerät bearbeiten: ${name}`).click();
    for (const [label, value] of Object.entries(values)) await page.getByLabel(label).fill(value);
    await button(page, "Speichern").click();
    await page.getByRole("dialog").waitFor({ state: "detached" });
  };
  await change("Delle am Bügel", { Seriennummer: "BEISPIEL-1", "Nächste fällige Prüfung": "2028-05-01" });
  await change("BEISPIEL-1", { Seriennummer: "", Bemerkung: "Neuer Bügel" });
  await change("Neuer Bügel", { Seriennummer: "BEISPIEL-2", Bemerkung: "" });

  const dialog = page.getByRole("dialog");
  await button(page, "Verlauf: BEISPIEL-2").click();
  // Nur Angaben, zu denen schon einmal etwas eingetragen wurde.
  assert.deepEqual(await dialog.getByRole("heading", { level: 3 }).allTextContents(), ["Seriennummer", "Nächste Prüfung", "Bemerkung"]);
  assert.deepEqual(await dialog.locator("li b").allTextContents(), [
    "BEISPIEL-2", "Leer", "BEISPIEL-1", "1. Mai 2028", "1. Mai 2027", "Leer", "Neuer Bügel", "Delle am Bügel",
  ]);
  // Die Bemerkung ist leer, also bleibt die Seriennummer nötig.
  await button(page, "Seriennummer zurückholen: Leer").click();
  await dialog.getByText("Nicht zurückgeholt. Das Gerät braucht eine Seriennummer oder eine Bemerkung.").waitFor();
  await button(page, "Bemerkung zurückholen: Delle am Bügel").click();
  await page.getByRole("status").getByText("Zurückgeholt.").waitFor();
  await button(page, "Verlauf: BEISPIEL-2").click();
  await button(page, "Seriennummer zurückholen: Leer").click();
  await button(page, "Verlauf: Delle am Bügel").click();
  await button(page, "Nächste Prüfung zurückholen: 1. Mai 2027").click();
  await page.getByText("Nächste fällige Prüfung: 1. Mai 2027").waitFor();
  await page.reload();
  await page.getByText("Nächste fällige Prüfung: 1. Mai 2027").waitFor();
  await button(page, "Gerät bearbeiten: Delle am Bügel").waitFor();
});

scenario("Verlauf der Menge: eine höhere ist noch nicht gepackt, auch ohne Netz", async ({ open, context }) => {
  const page = await open();
  await page.evaluate(() => navigator.serviceWorker.ready);
  await createStock(page, { title: "Kabel", quantity: 50 });
  await nav(page, "Projekte");
  await createProject(page, { name: "Gala" });
  await context.setOffline(true);
  await plan(page, "Kabel", 8);
  assert.equal(await page.getByRole("button", { name: /^Verlauf/ }).count(), 0);
  const setQuantity = async (quantity) => {
    await button(page, "Menge ändern: Kabel").click();
    await page.getByLabel("Stückzahl").fill(String(quantity));
    await button(page, "Speichern").click();
    await page.getByRole("dialog").waitFor({ state: "detached" });
  };
  await setQuantity(3);
  await setQuantity(5);
  await page.getByRole("checkbox", { name: /Kabel/ }).click();
  await page.getByText("1 von 1 gepackt").waitFor();
  const amount = (text) => page.locator(".check .amount").getByText(text, { exact: true }).waitFor();

  // Weniger lässt den Haken stehen.
  await button(page, "Verlauf der Menge: Kabel").click();
  assert.deepEqual(await page.getByRole("dialog").locator("li b").allTextContents(), ["5", "3", "8"]);
  await assertFitsPhone(page);
  await button(page, "Zurückholen: 3").click();
  await amount("3");
  await page.getByText("1 von 1 gepackt").waitFor();

  await button(page, "Verlauf der Menge: Kabel").click();
  await button(page, "Zurückholen: 8").click();
  await amount("8");
  await page.getByText("0 von 1 gepackt").waitFor();
  await page.reload();
  await amount("8");
  await page.getByText("0 von 1 gepackt").waitFor();
  await assertFitsPhone(page);
}, { viewport: { width: 360, height: 640 }, hasTouch: true, isMobile: true });

scenario("aus dem Einplanen heraus lässt sich das erste Material anlegen", async ({ open }) => {
  const page = await open();
  await createProject(page, { name: "Gala" });
  await button(page, "Material einplanen").click();
  await page.getByRole("dialog").getByRole("button", { name: "Neues Material" }).click();
  await page.getByLabel("Titel", { exact: true }).fill("Hazer");
  await page.getByLabel("Stückzahl").fill("2");
  await button(page, "Anlegen").click();
  await page.getByText("Material angelegt.").waitFor();
});

scenario("Beim Anlegen und Bearbeiten werden vorhandene Standorte vorgeschlagen", async ({ open }) => {
  const page = await open();
  // Was der Browser zum Feld anbietet. Seine Liste selbst ist im Test nicht zu sehen.
  const suggested = () =>
    page.getByLabel("Standort", { exact: true }).evaluate((input) => [...input.list.options].map((option) => option.value));
  await createStock(page, { title: "Hazer", quantity: 2, place: "Regal 4" });
  await createStock(page, { title: "LED Spot", quantity: 10, place: "Regal 1" });
  await createStock(page, { title: "Kabel", quantity: 40, place: "Regal 4" });
  await createStock(page, { title: "Klemmen", quantity: 80 });
  await button(page, "Neues Material").click();
  assert.deepEqual(await suggested(), ["Regal 1", "Regal 4"]);

  await page.getByLabel("Titel", { exact: true }).fill("Traverse");
  await page.getByLabel("Stückzahl").fill("6");
  await page.getByLabel("Standort", { exact: true }).fill("Halle 2");
  await button(page, "Anlegen").click();
  await page.getByRole("dialog").waitFor({ state: "detached" });
  await page.getByRole("link", { name: /Klemmen/ }).click();
  await button(page, "Bearbeiten").click();
  assert.deepEqual(await suggested(), ["Halle 2", "Regal 1", "Regal 4"]);
});
