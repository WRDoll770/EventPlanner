// Klicktests für die Seite „Hauptserver“ mit zwei echten Servern.
import assert from "node:assert/strict";
import { assertFitsPhone, button, createAccount, createProject, heading, nav, scenario, serveApp, setUp, signIn } from "./browser.mjs";

/** Server 2 springt nach 10 Sekunden ein. */
const SOON = { timeout: 45_000 };
const dialog = (page) => page.getByRole("dialog");
const inDialog = (page, name) => dialog(page).getByRole("button", { name, exact: true });
const origin = ({ url }) => url.replace(/\/$/, "");
/** Der Wert neben einer Bezeichnung im Abschnitt „Server 1“ oder „Server 2“. */
const fact = (page, section, name) =>
  page.locator("section").filter({ has: page.getByRole("heading", { name: section, exact: true }) }).locator(`dt:text-is("${name}") + dd`);

async function servePair() {
  const [first, second] = await Promise.all([serveApp(), serveApp()]);
  const stop = () => Promise.all([first.stop(), second.stop()]);
  return { url: first.url, code: first.code, first, second, stop };
}

async function openPage(page) {
  await nav(page, "Personen");
  await page.getByRole("link", { name: "Hauptserver" }).click();
  await heading(page, "Hauptserver").waitFor();
}

/** Der Weg ohne Anfrage: Der Admin trägt alles auf Server 1 ein. */
async function openConnectForm(page) {
  await page.getByText("Lieber alles hier eintragen?").click();
}

async function connect(page, { address, code }) {
  await page.getByLabel("Adresse des neuen Servers").fill(address);
  await page.getByLabel("Einmalcode aus seinem Protokoll").fill(code);
  await button(page, "Verbinden").click();
}

async function connected(tools) {
  const { first, second } = tools.server;
  const page = await tools.open();
  await setUp(page, tools.server);
  await createProject(page, { name: "Stadtfest" });
  await page.getByText("Alles ist auf dem Server").waitFor();
  await openPage(page);
  await openConnectForm(page);
  await connect(page, { address: origin(second), code: second.code });
  await fact(page, "Server 2", "Kopie").getByText("Vollständig").waitFor(SOON);
  return { page, first, second };
}

const PHONE = { width: 390, height: 844 };

scenario("Zweiten Server verbinden, Zustand sehen und wieder trennen", async (tools) => {
  const { second } = tools.server;
  const page = await tools.open();
  await setUp(page, tools.server);
  await createProject(page, { name: "Stadtfest" });
  await page.getByText("Alles ist auf dem Server").waitFor();
  await openPage(page);
  await openConnectForm(page);
  await assertFitsPhone(page);

  await button(page, "Verbinden").click();
  await page.getByText("Bitte trag die Adresse des neuen Servers ein.").waitFor();
  await connect(page, { address: "http://127.0.0.1:9", code: second.code });
  await page.getByText("Der andere Server ist nicht erreichbar.").waitFor();
  await connect(page, { address: origin(second), code: "ABCDE-FGHJK-LMNPQ-RSTUV" });
  await page.getByRole("alert").getByText(/Einmalcode/).waitFor();
  assert.equal(await page.getByLabel("Adresse dieses Servers").inputValue(), origin(tools.server.first));
  await connect(page, { address: origin(second), code: second.code });

  await fact(page, "Server 2", "Verbindung").getByText("Verbunden", { exact: true }).waitFor(SOON);
  await fact(page, "Server 2", "Kopie").getByText("Vollständig").waitFor(SOON);
  assert.equal(await fact(page, "Server 1", "Adresse").textContent(), origin(tools.server.first));
  assert.equal(await fact(page, "Server 2", "Adresse").textContent(), origin(second));
  await assertFitsPhone(page);

  // Ohne Server 2 gibt es keinen Tausch, und die Seite nennt den Grund.
  assert.ok(await button(page, "Rollen tauschen").isEnabled());
  await second.halt();
  await page.getByText("Tauschen geht erst, wenn beide Server verbunden sind.").waitFor(SOON);
  assert.ok(await button(page, "Rollen tauschen").isDisabled());

  await button(page, "Server 2 trennen").click();
  await inDialog(page, "Abbrechen").click();
  await dialog(page).waitFor({ state: "detached" });
  await button(page, "Server 2 trennen").click();
  await inDialog(page, "Trennen").click();
  await page.getByText("Er weiß es noch nicht, schalte ihn am besten ab.").waitFor(SOON);
  await page.getByRole("heading", { name: "Zweiten Server verbinden" }).waitFor();

  // Er erfährt es, sobald er wieder läuft, und nimmt dann nichts mehr an.
  await second.restart();
  const answer = async () => {
    const response = await fetch(`${second.url}api/server`);
    return `${response.status} ${await response.text()}`;
  };
  while (!(await answer()).startsWith("410")) await page.waitForTimeout(200);
  assert.match(await answer(), /kein Hauptserver mehr/);
  await nav(page, "Projekte");
  await page.getByRole("link", { name: /Stadtfest/ }).waitFor();
}, { serve: servePair, viewport: PHONE });

/** Füllt auf dem neuen Server das Formular aus und fragt den ersten. */
async function ask(page, { first, second, code = second.code }) {
  await page.getByLabel("Einmalcode").fill(code);
  await page.getByLabel("Adresse des ersten Servers").fill(origin(first));
  await button(page, "Beim ersten Server anfragen").click();
}

const REQUEST = "Ein neuer Server möchte Server 2 werden";

scenario("Der neue Server fragt beim Einrichten an, und ein Admin bestätigt", async (tools) => {
  const { first, second } = tools.server;
  const admin = await tools.open();
  await setUp(admin, tools.server);
  await createProject(admin, { name: "Stadtfest" });
  await admin.getByText("Alles ist auf dem Server").waitFor();
  await openPage(admin);

  const fresh = await (await tools.anotherBrowser()).context.newPage();
  await fresh.goto(second.url);
  await heading(fresh, "Server einrichten").waitFor();
  await assertFitsPhone(fresh);
  await button(fresh, "Als zweiten Server verwenden").click();
  await heading(fresh, "Als zweiten Server verwenden").waitFor();
  await assertFitsPhone(fresh);
  assert.equal(await fresh.getByLabel("Adresse dieses neuen Servers").inputValue(), origin(second));
  await button(fresh, "Beim ersten Server anfragen").click();
  await fresh.getByText("Bitte trag den Einmalcode aus dem Protokoll ein.").waitFor();
  await ask(fresh, { first, second, code: "ABCDE-FGHJK-LMNPQ-RSTUV" });
  await fresh.getByText("Der Einmalcode stimmt nicht.").waitFor();

  await ask(fresh, { first, second });
  await heading(fresh, "Jetzt auf dem ersten Server bestätigen").waitFor();
  await assertFitsPhone(fresh);
  const link = fresh.getByRole("link", { name: "die Seite „Hauptserver“" });
  assert.equal(await link.getAttribute("href"), `${first.url}#/hauptserver`);

  // Abgelehnt: Der neue Server erfährt es und kann noch einmal fragen.
  await admin.getByRole("heading", { name: REQUEST }).waitFor(SOON);
  await assertFitsPhone(admin);
  await button(admin, "Ablehnen").click();
  await admin.getByText("Die Anfrage ist abgelehnt.").waitFor();
  await admin.getByRole("heading", { name: REQUEST }).waitFor({ state: "detached" });
  await fresh.getByText("hat ein Admin die Anfrage abgelehnt").waitFor(SOON);
  await button(fresh, "Beim ersten Server anfragen").click();
  await heading(fresh, "Jetzt auf dem ersten Server bestätigen").waitFor();

  await admin.getByRole("heading", { name: REQUEST }).waitFor(SOON);
  const number = (await fresh.locator(".check-number").textContent()).trim();
  const input = admin.getByLabel("Zahl, die der neue Server zeigt");
  await button(admin, "Bestätigen").click();
  await admin.getByText("Bitte tipp die Zahl ab, die der neue Server zeigt.").waitFor();
  await input.fill(number === "000 000" ? "000 001" : "000 000");
  await button(admin, "Bestätigen").click();
  await admin.getByText("Die Zahl stimmt nicht.").waitFor();
  // Die Seite lädt alle paar Sekunden neu, das Getippte bleibt trotzdem stehen.
  await input.fill(number.slice(0, 3));
  await admin.waitForTimeout(3500);
  assert.equal(await input.inputValue(), number.slice(0, 3));
  await input.fill(number.replace(" ", ""));
  await button(admin, "Bestätigen").click();
  await fact(admin, "Server 2", "Kopie").getByText("Vollständig").waitFor(SOON);
  assert.equal(await fact(admin, "Server 1", "Adresse").textContent(), origin(first));
  assert.equal(await fact(admin, "Server 2", "Adresse").textContent(), origin(second));

  await heading(fresh, "Dieser Server ist jetzt Server 2").waitFor(SOON);
  await button(fresh, "Zur Anmeldung").click();
  await signIn(fresh, "Kim");
  await fresh.getByRole("link", { name: /Stadtfest/ }).waitFor(SOON);
}, { serve: servePair, viewport: PHONE });

scenario("Eine abgebrochene Anfrage lässt sich nicht mehr bestätigen", async (tools) => {
  const { first, second } = tools.server;
  const admin = await tools.open();
  await setUp(admin, tools.server);
  await openPage(admin);
  const fresh = await (await tools.anotherBrowser()).context.newPage();
  await fresh.goto(second.url);
  await button(fresh, "Als zweiten Server verwenden").click();
  await ask(fresh, { first, second });
  const number = await fresh.locator(".check-number").textContent();
  await button(fresh, "Abbrechen").click();
  await heading(fresh, "Als zweiten Server verwenden").waitFor();
  await button(fresh, "Zurück").click();
  await heading(fresh, "Server einrichten").waitFor();

  await admin.getByLabel("Zahl, die der neue Server zeigt").fill(number, SOON);
  await button(admin, "Bestätigen").click();
  // Die Karte verschwindet mit der Anfrage, der Grund bleibt aber stehen.
  await admin.getByText("Diese Anfrage gilt nicht mehr.").waitFor();
  await admin.getByRole("heading", { name: REQUEST }).waitFor({ state: "detached" });
  await admin.getByText("Es gibt nur diesen einen Server.").waitFor();
}, { serve: servePair });

scenario("Rollen tauschen", async (tools) => {
  const { page, first, second } = await connected(tools);
  await button(page, "Rollen tauschen").click();
  await inDialog(page, "Tauschen").click();
  await page.getByText("Die Rollen sind getauscht.").waitFor(SOON);
  await fact(page, "Server 1", "Adresse").getByText(origin(second)).waitFor(SOON);
  await fact(page, "Server 2", "Adresse").getByText(origin(first)).waitFor(SOON);
}, { serve: servePair });

scenario("Server 1 ist verloren, Server 2 wird befördert", async (tools) => {
  const { page, first, second } = await connected(tools);
  await first.halt();
  // Eine offene Seite wechselt von selbst und zeigt, was jetzt gilt.
  await page.getByText("Meistens musst du nichts tun").waitFor(SOON);
  const other = await (await tools.anotherBrowser()).context.newPage();
  const isStandingIn = async () => (await fetch(`${second.url}api/server`)).status === 200;
  while (!(await isStandingIn())) await other.waitForTimeout(200);
  await other.goto(second.url);
  await signIn(other, "Kim");
  await openPage(other);
  await other.getByText("Meistens musst du nichts tun").waitFor(SOON);
  await button(other, "Server 2 zu Server 1 machen").click();
  // Ohne die Bestätigung geht nichts.
  assert.ok(await inDialog(other, "Zu Server 1 machen").isDisabled());
  await dialog(other).getByLabel("Server 1 ist dauerhaft verloren").check();
  await inDialog(other, "Zu Server 1 machen").click();
  await other.getByText("Dieser Server ist jetzt Server 1.").waitFor(SOON);
  await fact(other, "Server 1", "Adresse").getByText(origin(second)).waitFor(SOON);
  await fact(other, "Server 2", "Adresse").getByText(origin(first)).waitFor();
}, { serve: servePair });

scenario("Nach einem Backup ohne Server 2 findet ihn die Seite wieder", async (tools) => {
  const { first, second } = tools.server;
  const page = await tools.open();
  await setUp(page, tools.server);
  await first.backup();
  await page.getByText("Alles ist auf dem Server").waitFor(SOON);
  await openPage(page);
  await openConnectForm(page);
  await connect(page, { address: origin(second), code: second.code });
  await fact(page, "Server 2", "Kopie").getByText("Vollständig").waitFor(SOON);
  await first.restore();

  // Ein Backup beendet alle Sitzungen.
  await button(page, "Neu anmelden").click(SOON);
  await signIn(page, "Kim");
  await openPage(page);
  await page.getByRole("heading", { name: "Zweiten Server verbinden" }).waitFor(SOON);
  await page.getByText("Nach einem Backup fehlt Server 2 hier?").click();
  await page.getByLabel("Adresse von Server 2").fill(origin(second));
  await button(page, "Server 2 wiederfinden").click();
  await page.getByText("Server 2 ist wieder da.").waitFor(SOON);
  await fact(page, "Server 2", "Kopie").getByText("Vollständig").waitFor(SOON);
}, { serve: servePair });

scenario("Nur Admins sehen die Seite, und der Server lehnt andere ab", async (tools) => {
  const page = await tools.open();
  await setUp(page, tools.server);
  await createAccount(page, "Alex");
  const alex = await (await tools.anotherBrowser()).open();
  await signIn(alex, "Alex");
  await heading(alex, "Projekte").waitFor();
  await alex.goto(`${tools.server.url}#/hauptserver`);
  await heading(alex, "Hauptserver").waitFor();
  await alex.getByText(/Admin/).first().waitFor();
  assert.equal(await alex.getByLabel("Einmalcode aus seinem Protokoll").count(), 0);
  const statuses = await alex.evaluate(() => Promise.all([
    ["GET", "api/main-servers"], ["DELETE", "api/main-servers/second"],
    ["POST", "api/main-servers/swap"], ["POST", "api/main-servers/promote"],
  ].map(async ([method, path]) => (await fetch(path, { method })).status)));
  assert.deepEqual(statuses, [403, 403, 403, 403]);
}, { serve: serveApp });
