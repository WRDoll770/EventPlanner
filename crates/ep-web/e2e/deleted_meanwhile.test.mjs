// Klicktest für den Hinweis, dass etwas Geändertes inzwischen gelöscht ist. Welche
// Fälle dazugehören, prüfen die Tests in `ep-core`.
import assert from "node:assert/strict";
import { assertFitsPhone, button, createAccount, createProject, grant, nav, openProject, scenario, serveApp, setUp, signIn, openHint } from "./browser.mjs";

const allSent = (page) => page.getByText("Alles ist auf dem Server").waitFor();
const entry = (page, name) => page.locator("main .rows > li").filter({ has: page.getByText(name, { exact: true }) });
const hint = (page) => page.getByRole("region", { name: "Inzwischen gelöscht" });
const told = (page, name) => hint(page).getByRole("listitem").filter({ hasText: name });
const dialog = (page) => page.getByRole("dialog");

async function openFiles(page) {
  await openProject(page, "Stadtfest");
  await page.getByRole("navigation", { name: "Bereiche des Projekts" }).getByRole("link", { name: "Dateien" }).click();
  await page.getByRole("heading", { level: 2, name: "Dateien", exact: true }).waitFor();
}

async function rename(page, name, next) {
  await button(page, `Bearbeiten: ${name}`).click();
  await dialog(page).getByLabel("Name").fill(next);
  await button(dialog(page), "Speichern").click();
  await dialog(page).waitFor({ state: "detached" });
  await entry(page, next).waitFor();
}

async function remove(page, name) {
  await button(page, `Bearbeiten: ${name}`).click();
  await button(dialog(page), "Löschen").click();
  await dialog(page).getByText("Unter „Gelöschtes“ kannst du das rückgängig machen.").waitFor();
  await button(dialog(page), "Löschen").click();
  await dialog(page).waitFor({ state: "detached" });
}

scenario("Wer offline etwas inzwischen Gelöschtes geändert hat, erfährt es auf allen Geräten", async ({ open, server, anotherBrowser }) => {
  const kim = await open();
  await setUp(kim, server);
  await createProject(kim, { name: "Stadtfest" });
  for (const name of ["Alex", "Robin"]) {
    await createAccount(kim, name);
    for (const permission of ["edit_projects", "write_files", "view_all_files"]) await grant(kim, name, permission);
  }
  await allSent(kim);

  const devices = [];
  for (const name of ["Alex", "Robin", "Robin"]) {
    const browser = await anotherBrowser();
    const page = await browser.open();
    await signIn(page, name);
    await openFiles(page);
    devices.push({ page, context: browser.context });
  }
  const [alex, laptop, phone] = devices.map(({ page }) => page);
  const names = ["Notiz", "Plan", "Rigg", "Text"];
  await alex.locator('input[type=file][aria-label="Dateien hochladen"]').setInputFiles(
    names.map((name) => ({ name: `${name}.txt`, mimeType: "text/plain", buffer: Buffer.from(name) })),
  );
  for (const page of [alex, laptop, phone]) {
    for (const name of names) await entry(page, `${name}.txt`).waitFor();
  }
  await allSent(alex);

  await devices[1].context.setOffline(true);
  await laptop.getByText("Offline", { exact: true }).waitFor();
  for (const name of names) await rename(laptop, `${name}.txt`, `${name} neu.txt`);
  for (const name of names) await remove(alex, `${name}.txt`);
  await allSent(alex);
  await entry(phone, "Text.txt").waitFor({ state: "detached" });
  assert.equal(await hint(phone).count(), 0);

  await devices[1].context.setOffline(false);
  await allSent(laptop);
  for (const page of [laptop, phone]) {
    await openHint(page, "Inzwischen gelöscht");
    for (const name of names) await told(page, `${name} neu.txt`).getByText("Datei in Stadtfest").waitFor();
    await told(page, "Plan neu.txt").getByText(/^Gelöscht am .* von Alex$/).waitFor();
  }
  await nav(alex, "Gelöschtes");
  await alex.getByText("Jemand hat es noch geändert").nth(3).waitFor();
  assert.equal(await hint(alex).count(), 0);
  await phone.setViewportSize({ width: 390, height: 844 });
  await assertFitsPhone(phone);

  // Bestätigt am Handy, weg auf beiden Geräten. Gelöscht bleibt es.
  await button(phone, "Verstanden: Rigg neu.txt").click();
  await told(phone, "Rigg neu.txt").waitFor({ state: "detached" });
  await told(laptop, "Rigg neu.txt").waitFor({ state: "detached" });
  assert.equal(await phone.evaluate(() => document.activeElement?.tagName), "MAIN");

  // Mit einem Klick zurück, mit dem neuen Namen, für alle.
  await button(laptop, "Wiederherstellen: Notiz neu.txt").click();
  await laptop.getByRole("status").getByText("„Notiz neu.txt“ ist wiederhergestellt.").waitFor();
  await openFiles(alex);
  await entry(alex, "Notiz neu.txt").waitFor();
  await told(phone, "Notiz neu.txt").waitFor({ state: "detached" });

  // Holt es jemand anderes zurück, ist nichts mehr zu tun.
  await nav(alex, "Gelöschtes");
  await button(alex, "Wiederherstellen: Text neu.txt").click();
  for (const page of [laptop, phone]) await told(page, "Text neu.txt").waitFor({ state: "detached" });

  await phone.reload();
  await openHint(phone, "Inzwischen gelöscht");
  await told(phone, "Plan neu.txt").waitFor();
  assert.equal(await hint(phone).getByRole("listitem").count(), 1);
  await button(phone, "Verstanden: Plan neu.txt").click();
  await hint(phone).waitFor({ state: "detached" });
  await hint(laptop).waitFor({ state: "detached" });
  await allSent(phone);
  await phone.reload();
  await nav(phone, "Gelöschtes");
  for (const name of ["Rigg", "Plan"]) await phone.locator(".row.deleted").filter({ hasText: `${name} neu.txt` }).waitFor();
  assert.equal(await hint(phone).count(), 0);
}, { serve: serveApp });

scenario("Ohne Netz bestätigt: mehrere auf einmal, und nach dem Neuladen bleibt es dabei", async ({ open, server, anotherBrowser }) => {
  const kim = await open();
  await setUp(kim, server);
  for (const name of ["Alex", "Robin"]) {
    await createAccount(kim, name);
    await grant(kim, name, "edit_projects");
  }
  const people = [];
  for (const name of ["Alex", "Robin"]) {
    const browser = await anotherBrowser();
    const page = await browser.open();
    await signIn(page, name);
    people.push({ page, context: browser.context });
  }
  const [alex, robin] = people;
  for (const name of ["Gala", "Hafenkonzert"]) {
    // Von Kim, denn als Owner dürfte Alex entscheiden, und es gäbe einen Konflikt.
    await nav(kim, "Projekte");
    await createProject(kim, { name });
  }
  await allSent(kim);
  for (const { page } of people) await page.getByRole("link", { name: /Hafenkonzert/ }).waitFor();
  await robin.page.evaluate(() => navigator.serviceWorker.ready);
  await robin.context.setOffline(true);
  await robin.page.getByText("Offline", { exact: true }).waitFor();
  for (const name of ["Gala", "Hafenkonzert"]) {
    await openProject(robin.page, name);
    await button(robin.page, "Bearbeiten").click();
    await dialog(robin.page).getByLabel("Location").fill("Halle 3");
    await button(robin.page, "Speichern").click();
    await dialog(robin.page).waitFor({ state: "detached" });
    await openProject(alex.page, name);
    await button(alex.page, "Löschen").click();
    await button(dialog(alex.page), "Löschen").click();
    await dialog(alex.page).waitFor({ state: "detached" });
  }
  await allSent(alex.page);
  await robin.context.setOffline(false);
  await openHint(robin.page, "Inzwischen gelöscht");
  await told(robin.page, "Hafenkonzert").getByText("Projekt", { exact: true }).waitFor();
  await allSent(robin.page);

  await robin.context.setOffline(true);
  await robin.page.getByText("Offline", { exact: true }).waitFor();
  await button(robin.page, "Alles verstanden").click();
  await hint(robin.page).waitFor({ state: "detached" });
  await robin.page.reload();
  await robin.page.getByText("2 Einträge warten auf den Server").waitFor();
  assert.equal(await hint(robin.page).count(), 0);
  await robin.context.setOffline(false);
  await allSent(robin.page);
  assert.equal(await hint(robin.page).count(), 0);
}, { serve: serveApp });
