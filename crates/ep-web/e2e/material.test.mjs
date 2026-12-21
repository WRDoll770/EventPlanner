import assert from "node:assert/strict";
import { assertFitsPhone, button, createProject, heading, scenario } from "./browser.mjs";

const nav = (page, name) => page.getByRole("navigation", { name: "Hauptmenü" }).getByRole("link", { name }).click();

async function createStock(page, { title, quantity, place = "", specifics = "" }) {
  await nav(page, "Material");
  await button(page, "Neues Material").click();
  await page.getByLabel("Titel", { exact: true }).fill(title);
  await page.getByLabel("Stückzahl").fill(String(quantity));
  await page.getByLabel("Standort", { exact: true }).fill(place);
  await page.getByLabel("Besonderheiten").fill(specifics);
  await button(page, "Anlegen").click();
  await page.getByRole("dialog").waitFor({ state: "detached" });
}

async function openProject(page, name) {
  await nav(page, "Projekte");
  await page.getByRole("link", { name: new RegExp(name) }).click();
  await heading(page, name).waitFor();
}

/** Drei Schritte ab der Projektseite: öffnen, Menge eingeben, bestätigen. */
async function plan(page, title, quantity) {
  await button(page, "Material einplanen").click();
  await page.getByRole("dialog").getByLabel(title).fill(String(quantity));
  await button(page, "Einplanen").click();
  await page.getByRole("dialog").waitFor({ state: "detached" });
}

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
  await page.getByRole("link", { name: "Packliste" }).click();
  await page.getByRole("heading", { name: "Gelöschtes Material" }).waitFor();
});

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
