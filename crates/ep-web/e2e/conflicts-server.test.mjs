// Klicktests für Konflikte über den echten Server. Alle Regeln und Ansichten im
// Einzelnen prüft conflicts.test.mjs.
import assert from "node:assert/strict";

import { button, createAccount, createProject, grant, heading, nav, scenario, serveApp, setUp, signIn } from "./browser.mjs";

const allSent = (page) => page.getByText("Alles ist auf dem Server").waitFor();
const openConflicts = (page) => page.getByRole("link", { name: "Konflikte (1)" }).click();
const card = (page) => page.getByRole("region", { name: "Gala" });
const location = (page, text) => page.getByRole("definition").getByText(text, { exact: true });

async function goOffline(...people) {
  for (const { page, context } of people) {
    await context.setOffline(true);
    await page.getByText("Offline").waitFor();
  }
}

async function goOnline({ page, context }) {
  await context.setOffline(false);
  await allSent(page);
}

async function setLocation(page, value) {
  await button(page, "Bearbeiten").click();
  await page.getByRole("dialog").getByLabel("Location").fill(value);
  await button(page, "Speichern").click();
  await page.getByRole("dialog").waitFor({ state: "detached" });
}

/**
 * Der Admin Kim und Alex haben das Projekt „Gala“ offen und ändern beide ohne
 * Netz die Location. Danach sind beide wieder verbunden.
 */
async function disputed({ open, context, server, anotherBrowser }, permissions) {
  const kim = { page: await open(), context };
  await setUp(kim.page, server);
  await createProject(kim.page, { name: "Gala", location: "Halle 1" });
  await createAccount(kim.page, "Alex");
  for (const permission of permissions) await grant(kim.page, "Alex", permission);
  await allSent(kim.page);

  const other = await anotherBrowser();
  const alex = { page: await other.open(), context: other.context };
  await signIn(alex.page, "Alex");
  await alex.page.getByRole("link", { name: /Gala/ }).click();
  await heading(alex.page, "Gala").waitFor();
  await allSent(alex.page);

  await goOffline(kim, alex);
  await setLocation(kim.page, "Halle 2");
  await setLocation(alex.page, "Halle 3");
  await goOnline(kim);
  await goOnline(alex);
  for (const { page } of [kim, alex]) {
    await openConflicts(page);
    await card(page).getByText("Projekt · 1 Angabe offen").waitFor();
  }
  return { kim, alex };
}

scenario("Zwei Browser ändern offline dasselbe Feld, der Admin entscheidet für alle", async (browser) => {
  const { kim, alex } = await disputed(browser, ["edit_projects"]);
  await card(kim.page).getByText(/^Alex, /).waitFor();
  await card(alex.page).getByText(/^Kim, /).waitFor();
  await alex.page.getByText("Entscheiden kann, wer das Recht").waitFor();
  assert.equal(await card(alex.page).getByRole("button", { name: /behalten|auswählen/ }).count(), 0);

  await button(kim.page, "Die von Alex behalten").click();
  // Alex erfährt es ohne Neuladen.
  for (const { page } of [kim, alex]) {
    await page.getByText("Alles geklärt").waitFor();
    await page.getByText("Zuletzt entschieden").click();
    await page.getByText("Es gilt: Halle 3").waitFor();
  }
  await alex.page.getByText(/^Entschieden von: Kim, /).waitFor();
  await allSent(kim.page);
  assert.equal(await kim.page.getByText("noch nicht bestätigt").count(), 0);
  await nav(kim.page, "Projekte");
  await kim.page.getByRole("link", { name: /Gala.*Halle 3/ }).waitFor();
}, { serve: serveApp });

scenario("Wer offline zu spät entscheidet, erfährt vom Server wer schneller war", async (browser) => {
  const { kim, alex } = await disputed(browser, ["edit_projects", "resolve_conflicts"]);
  await goOffline(alex);
  await button(alex.page, "Meine behalten").click();
  await alex.page.getByText("Alles geklärt").waitFor();
  await button(kim.page, "Meine behalten").click();
  await kim.page.getByText("Alles geklärt").waitFor();
  await allSent(kim.page);

  await goOnline(alex);
  await alex.page.getByText("Gala, Location: Kim hat zuerst entschieden: „Halle 2“.").waitFor();
  await alex.page.getByRole("button", { name: /^Verstanden/ }).click();
  await alex.page.getByText("hat zuerst entschieden").waitFor({ state: "detached" });
  await alex.page.reload();
  await alex.page.getByText("Zuletzt entschieden").click();
  await alex.page.getByText("Es gilt: Halle 2").waitFor();
  assert.equal(await alex.page.getByText("hat zuerst entschieden").count(), 0);
}, { serve: serveApp });

scenario("Der Server lehnt eine Entscheidung ohne das Recht ab, die Frage bleibt offen", async (browser) => {
  const { kim, alex } = await disputed(browser, ["edit_projects", "resolve_conflicts"]);
  await goOffline(alex);
  // Kim entzieht das Recht, Alex' Browser weiß davon noch nichts.
  await grant(kim.page, "Alex", "resolve_conflicts", false);
  await button(alex.page, "Meine behalten").click();
  await alex.page.getByText("Alles geklärt").waitFor();

  await goOnline(alex);
  await alex.page.getByRole("alert").getByText(/Konflikte entscheiden/).waitFor();
  await card(alex.page).getByText("Projekt · 1 Angabe offen").waitFor();
  assert.equal(await card(alex.page).getByRole("button", { name: /behalten|auswählen/ }).count(), 0);
  await card(kim.page).getByText("Projekt · 1 Angabe offen").waitFor();
  await button(kim.page, "Meine behalten").click();
  await alex.page.getByText("Alles geklärt").waitFor();
  await nav(alex.page, "Projekte");
  await alex.page.getByRole("link", { name: /Gala/ }).click();
  await location(alex.page, "Halle 2").waitFor();
}, { serve: serveApp });
