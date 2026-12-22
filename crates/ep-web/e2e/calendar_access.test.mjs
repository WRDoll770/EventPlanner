// Klicktests für die App-Passwörter der Kalender-Apps mit dem echten Server.
import assert from "node:assert/strict";

import { assertFitsPhone, button, heading, scenario, serveApp, setUp } from "./browser.mjs";

const openAccount = async (page) => {
  await page.getByRole("link", { name: "Mein Konto: Kim" }).click();
  await heading(page, "Mein Konto").waitFor();
};

const labelField = (page) => page.getByLabel("Für welches Gerät?");
const shownValue = (page, name) =>
  page.locator(".fresh-login dl > div").filter({ hasText: name }).locator("code").innerText();

async function create(page, label) {
  await labelField(page).fill(label);
  await button(page, "App-Passwort anlegen").click();
  await page.getByRole("heading", { name: `Neues App-Passwort für „${label}“` }).waitFor();
  return {
    address: await shownValue(page, "Serveradresse"),
    user: await shownValue(page, "Benutzername"),
    password: await shownValue(page, "Passwort"),
  };
}

/** Meldet sich an wie eine Kalender-App hinter einem HTTPS-Proxy. */
async function askCalendar({ address, user, password }) {
  const authorization = `Basic ${Buffer.from(`${user}:${password}`).toString("base64")}`;
  const headers = { authorization, depth: "0", "x-forwarded-proto": "https" };
  return (await fetch(`${address}/caldav/`, { method: "PROPFIND", headers })).status;
}

scenario("App-Passwort anlegen, kopieren und widerrufen", async ({ open, context, server }) => {
  const page = await open();
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await setUp(page, server);
  await openAccount(page);
  await page.getByText("Noch gibt es kein App-Passwort.").waitFor();

  await button(page, "App-Passwort anlegen").click();
  await page.getByText("Nicht angelegt. Bitte gib an, wofür das App-Passwort ist").waitFor();

  const phone = await create(page, "Handy");
  await page.getByText("Dieses Passwort siehst du nur jetzt.").waitFor();
  await button(page, "Passwort kopieren").click();
  await page.getByText("Passwort kopiert.").waitFor();
  assert.equal(await page.evaluate(() => navigator.clipboard.readText()), phone.password);
  assert.equal(await askCalendar(phone), 207);
  await page.getByText("So geht es: iPhone und iPad").click();
  await page.getByText("Tippe auf „Kalender-Accounts“").waitFor();

  await button(page, "Fertig").click();
  const laptop = await create(page, "Laptop");
  await page.reload();
  await button(page, "Widerrufen: Handy").waitFor();
  assert.equal(await page.getByText(laptop.password).count(), 0);

  await button(page, "Widerrufen: Handy").click();
  await button(page, "Abbrechen").click();
  assert.equal(await askCalendar(phone), 207);
  await button(page, "Widerrufen: Handy").click();
  await page.getByRole("dialog").getByRole("button", { name: "Widerrufen" }).click();
  await button(page, "Widerrufen: Handy").waitFor({ state: "detached" });
  await button(page, "Widerrufen: Laptop").waitFor();
  assert.equal(await askCalendar(phone), 401);
  assert.equal(await askCalendar(laptop), 207);
}, { serve: serveApp });

scenario("Wer das neue App-Passwort widerruft, sieht es nicht mehr", async ({ open, server }) => {
  const page = await open();
  await setUp(page, server);
  await openAccount(page);
  await create(page, "Handy");
  await button(page, "Widerrufen: Handy").click();
  await page.getByRole("dialog").getByRole("button", { name: "Widerrufen" }).click();
  await page.getByText("Das App-Passwort „Handy“ gilt nicht mehr.").waitFor();
  assert.equal(await page.locator(".fresh-login").count(), 0);
}, { serve: serveApp });

scenario("Ohne Verbindung bleibt das neue App-Passwort stehen, der Rest nennt den Grund", async ({ open, context, server }) => {
  const page = await open();
  await setUp(page, server);
  await openAccount(page);
  const { password } = await create(page, "Handy");
  await page.evaluate(() => navigator.serviceWorker.ready);
  await context.setOffline(true);
  await server.halt();
  await page.getByText("Du bist offline.").waitFor();
  assert.equal(await labelField(page).count(), 0);
  await page.getByText(password).waitFor();
}, { serve: serveApp });

scenario("Geht nur die Antwort verloren, steht der Eintrag trotzdem in der Liste", async ({ open, server }) => {
  const page = await open();
  await setUp(page, server);
  await openAccount(page);
  await page.route("**/api/app-passwords", async (route) => {
    if (route.request().method() !== "POST") return route.fallback();
    await route.fetch();
    await route.abort();
  });
  await labelField(page).fill("Handy");
  await button(page, "App-Passwort anlegen").click();
  await page.getByText("Der Server hat nicht geantwortet.").waitFor();
  await button(page, "Widerrufen: Handy").waitFor();
}, { serve: serveApp });

scenario("App-Passwörter auf dem Handy", async ({ open, server }) => {
  const page = await open();
  await setUp(page, server);
  await openAccount(page);
  await create(page, "Tablet im Lager neben der Werkstatt");
  await button(page, "Widerrufen: Tablet im Lager neben der Werkstatt").waitFor();
  await page.getByText("So geht es: Android").click();
  await assertFitsPhone(page);
}, { serve: serveApp, viewport: { width: 360, height: 740 } });
