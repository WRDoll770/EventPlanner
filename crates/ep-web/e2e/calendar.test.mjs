import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { assertFitsPhone, button, createProject, scenario } from "./browser.mjs";

/** Klickt auf „Kalender exportieren“ und liest die Datei, die dabei entsteht. */
async function exportCalendar(page) {
  const [download] = await Promise.all([page.waitForEvent("download"), button(page, "Kalender exportieren").click()]);
  const text = await readFile(await download.path(), "utf8");
  const values = (name) => [...text.matchAll(new RegExp(`^${name}[^:\r\n]*:(.*)\r$`, "gm"))].map((match) => match[1]);
  return { file: download.suggestedFilename(), text, values };
}

const allProjects = (page) => page.getByRole("link", { name: "Alle Projekte" }).click();

scenario("Kalender enthält genau die vorhandenen Projekte, auch ohne Netz", async ({ open, server, context }) => {
  const page = await open();
  assert.equal(await button(page, "Kalender exportieren").count(), 0); // noch nichts zu exportieren
  await page.evaluate(() => navigator.serviceWorker.ready);
  await createProject(page, { name: "Gala, Teil 1", location: "Grüner Saal" });
  await allProjects(page);
  await createProject(page, { name: "Altes Fest", first: "2020-05-01", last: "2020-05-01" });
  await allProjects(page);
  await createProject(page, { name: "Abgesagt" });
  await button(page, "Löschen").click();
  await page.getByRole("dialog").getByRole("button", { name: "Löschen" }).click();
  await page.getByText("„Abgesagt“ ist gelöscht.").waitFor();

  await server.stop();
  await context.setOffline(true);
  await page.reload();
  const all = await exportCalendar(page);
  await page.getByText("Kalender mit 2 Projekten erstellt.").waitFor();
  assert.equal(all.file, "Projekte.ics");
  assert.ok(all.text.startsWith("BEGIN:VCALENDAR\r\n") && all.text.endsWith("END:VCALENDAR\r\n"));
  assert.deepEqual(all.values("SUMMARY"), ["Altes Fest", "Gala\\, Teil 1"]);
  assert.deepEqual(all.values("LOCATION"), ["Grüner Saal"]);
  assert.deepEqual(all.values("DTSTART"), ["20200501", "20270114"]);
  assert.deepEqual(all.values("DTEND"), ["20200502", "20270119"]); // der Tag nach dem Ende
});

scenario("ein einzelnes Projekt behält nach einer Änderung seine Kennung", async ({ open }) => {
  const page = await open();
  await createProject(page, { name: "Messe" });
  await allProjects(page);
  await createProject(page, { name: "Gala" });
  await button(page, "Kalender exportieren").focus();
  const before = await exportCalendar(page);
  assert.equal(before.file, "Projekt Gala.ics");
  assert.deepEqual(before.values("SUMMARY"), ["Gala"]);

  await button(page, "Bearbeiten").click();
  await page.getByLabel("Bis, mit Abbau").fill("2027-01-20");
  await button(page, "Speichern").click();
  await page.getByText("14. bis 20. Jan. 2027 (7 Tage)").waitFor();
  const after = await exportCalendar(page);
  assert.deepEqual(after.values("DTEND"), ["20270121"]);
  assert.deepEqual(after.values("UID"), before.values("UID"));
});

scenario("nennt Projekte, die nicht in den Kalender passen", async ({ open }) => {
  const page = await open();
  await createProject(page, { name: "Ewig", last: "9999-12-31" });
  await button(page, "Kalender exportieren").focus();
  await page.keyboard.press("Enter");
  await page.getByRole("alert").getByText("Nicht im Kalender: „Ewig“.").waitFor();
  await assertFitsPhone(page);
  await allProjects(page);
  await createProject(page, { name: "Gala" });
  await allProjects(page);
  await assertFitsPhone(page);
  assert.deepEqual((await exportCalendar(page)).values("SUMMARY"), ["Gala"]);
  await page.getByRole("alert").getByText("„Ewig“").waitFor();
}, { viewport: { width: 360, height: 640 } });
