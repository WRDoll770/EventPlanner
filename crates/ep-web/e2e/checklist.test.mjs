import assert from "node:assert/strict";
import { assertFitsPhone, button, createProject, createStock, heading, nav, plan, scenario } from "./browser.mjs";

const PHONE = { viewport: { width: 360, height: 640 }, hasTouch: true, isMobile: true };
const checklist = (page) => page.getByRole("region", { name: "Checkliste" });
const tab = (page, name) => page.getByRole("navigation", { name: "Bereiche des Projekts" }).getByRole("link", { name }).click();
const hasFocus = (locator) => locator.evaluate((element) => element === document.activeElement);

async function addTask(page, title) {
  await page.getByLabel("Neue Aufgabe").fill(title);
  await page.keyboard.press("Enter");
  await page.getByRole("checkbox", { name: title }).waitFor();
}

scenario("ohne Location ist der Punkt da, nach dem Eintragen ist er weg", async ({ open }) => {
  const page = await open();
  await createProject(page, { name: "Gala" });
  await checklist(page).getByText("1 offen").waitFor();
  await button(page, "Eintragen: Location fehlt").click();
  await page.getByRole("dialog").getByLabel("Location").fill("Stadthalle");
  await button(page, "Speichern").click();
  await checklist(page).getByText("Alles erledigt").waitFor();
  assert.equal(await page.getByText("Location fehlt").count(), 0);
});

scenario("eine bestätigte Überbuchung ist nach einer neuen Menge wieder offen", async ({ open }) => {
  const page = await open();
  await createStock(page, { title: "LED Spot", quantity: 10 });
  await nav(page, "Projekte");
  await createProject(page, { name: "Winterklang", location: "Halle 1" });
  await plan(page, "LED Spot", 6);
  await nav(page, "Projekte");
  await createProject(page, { name: "Gala", location: "Halle 2" });
  await plan(page, "LED Spot", 7);
  await tab(page, "Überblick");
  await checklist(page).getByText("3 zu wenig, auch gebraucht für Winterklang").waitFor();
  await checklist(page).getByText("2 offen").waitFor();

  await button(page, "Passt so: LED Spot ist überbucht").click();
  await checklist(page).getByText("1 offen").waitFor();
  // Bestätigtes ist zugeklappt, und der Fokus geht nicht verloren.
  const reopen = button(page, "Wieder öffnen: LED Spot ist überbucht");
  assert.equal(await reopen.isVisible(), false);
  assert.equal(await hasFocus(page.getByRole("heading", { name: "Checkliste" })), true);
  await page.reload();
  await page.getByText("Bestätigt (1)").click();
  await reopen.waitFor();

  // Zurücknehmen und noch einmal bestätigen.
  await reopen.click();
  await checklist(page).getByText("2 offen").waitFor();
  await button(page, "Passt so: LED Spot ist überbucht").click();
  await page.getByText("Bestätigt (1)").waitFor();

  await page.getByRole("link", { name: "Zur Packliste: Packliste ist nicht fertig gepackt" }).click();
  await button(page, "Menge ändern: LED Spot").click();
  await page.getByLabel("Stückzahl").fill("8");
  await button(page, "Speichern").click();
  await page.getByRole("dialog").waitFor({ state: "detached" });
  await tab(page, "Überblick");
  await checklist(page).getByText("4 zu wenig, auch gebraucht für Winterklang").waitFor();
  assert.equal(await page.getByText(/^Bestätigt/).count(), 0);
});

scenario("Aufgaben und Bestätigungen auf dem Handy ohne Netz", async ({ open, server, context }) => {
  const page = await open();
  await page.evaluate(() => navigator.serviceWorker.ready);
  await createProject(page, { name: "Gala" });
  await server.stop();
  await context.setOffline(true);

  await addTask(page, "Hotel buchen");
  // Gleich weitertippen, ohne das Feld neu zu wählen.
  assert.equal(await page.getByLabel("Neue Aufgabe").inputValue(), "");
  assert.equal(await hasFocus(page.getByLabel("Neue Aufgabe")), true);
  await addTask(page, "Genehmigung für die Straßensperrung am Haupteingang einholen");
  await checklist(page).getByText("3 offen").waitFor();
  await assertFitsPhone(page);
  await page.getByText("Hotel buchen").tap();
  await button(page, "Passt so: Location fehlt").tap();
  await checklist(page).getByText("1 offen").waitFor();

  await page.reload();
  await checklist(page).getByText("1 offen").waitFor();
  assert.equal(await page.getByRole("checkbox", { name: "Hotel buchen" }).isChecked(), true);
  await page.getByText("Bestätigt (1)").tap();
  await button(page, "Wieder öffnen: Location fehlt").waitFor();
  await assertFitsPhone(page);
}, PHONE);

scenario("Aufgaben nur mit der Tastatur umbenennen, abhaken und löschen", async ({ open }) => {
  const page = await open();
  await createProject(page, { name: "Gala", location: "Halle 1" });
  await page.getByLabel("Neue Aufgabe").focus();
  await page.keyboard.press("Enter");
  await page.getByText("Bitte schreib auf, was zu tun ist.").waitFor();
  await addTask(page, "Strom anmelden");

  const box = page.getByRole("checkbox", { name: "Strom anmelden" });
  await box.focus();
  await page.keyboard.press("Space");
  await checklist(page).getByText("Alles erledigt").waitFor();
  assert.equal(await hasFocus(box), true);
  await page.keyboard.press("Space");
  await checklist(page).getByText("1 offen").waitFor();

  await page.keyboard.press("Tab");
  await page.keyboard.press("Enter");
  await page.getByLabel("Aufgabe", { exact: true }).fill("Strom bestellen");
  await page.keyboard.press("Enter");
  await button(page, "Aufgabe bearbeiten: Strom bestellen").focus();
  await page.keyboard.press("Enter");
  await button(page, "Löschen").last().focus();
  await page.keyboard.press("Enter");
  await page.getByText("Sie verschwindet aus der Checkliste.").waitFor();
  await page.getByRole("dialog").getByRole("button", { name: "Löschen" }).focus();
  await page.keyboard.press("Enter");
  await checklist(page).getByText("Alles erledigt").waitFor();
  assert.equal(await page.getByRole("checkbox").count(), 0);
  await heading(page, "Gala").waitFor();
});

scenario("zwei Tabs benennen dieselbe Aufgabe um", async ({ open }) => {
  const one = await open();
  await createProject(one, { name: "Gala", location: "Halle 1" });
  await addTask(one, "Hotel");
  const two = await open(new URL(one.url()).hash);
  for (const page of [one, two]) await button(page, "Aufgabe bearbeiten: Hotel").click();
  await one.getByLabel("Aufgabe", { exact: true }).fill("Hotel buchen");
  await button(one, "Speichern").click();
  await one.getByRole("dialog").waitFor({ state: "detached" });

  await two.getByLabel("Aufgabe", { exact: true }).fill("Hotel bezahlen");
  await button(two, "Speichern").click();
  await two.getByText("Aufgabe: „Hotel buchen“").waitFor();
  await button(two, "Speichern").click();
  await one.getByRole("checkbox", { name: "Hotel bezahlen" }).waitFor();
});

scenario("scheitert das Speichern, bleibt die neue Aufgabe im Feld stehen", async ({ open }) => {
  const page = await open();
  await createProject(page, { name: "Gala" });
  await page.evaluate(() => {
    IDBObjectStore.prototype.add = () => { throw new DOMException("voll", "QuotaExceededError"); };
  });
  await page.getByLabel("Neue Aufgabe").fill("Hotel buchen");
  await button(page, "Hinzufügen").click();
  await checklist(page).getByText("Nicht gespeichert.").waitFor();
  assert.equal(await page.getByLabel("Neue Aufgabe").inputValue(), "Hotel buchen");
  await button(page, "Passt so: Location fehlt").click();
  await page.getByRole("alert").getByText("Nicht gespeichert.").waitFor();
  await checklist(page).getByText("1 offen").waitFor();
});
