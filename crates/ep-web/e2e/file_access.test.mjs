// Klicktests für Freigaben und Links nach außen mit dem echten Server.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { assertFitsPhone, button, createAccount, createProject, grant, openProject, scenario, serveApp, setUp, signIn } from "./browser.mjs";

const PHONE = { width: 390, height: 844 };
const allSent = (page) => page.getByText("Alles ist auf dem Server").waitFor();
const entry = (page, name) => page.locator("section[aria-label=Dateien] > .rows > li").filter({ has: page.getByText(name, { exact: true }) });
const place = (page, name) => page.getByRole("heading", { level: 2, name, exact: true }).waitFor();
const dialog = (page) => page.getByRole("dialog", { name: "Zugriff" });
const people = (page) => dialog(page).getByRole("list", { name: "Freigegeben für" }).getByRole("listitem");
const links = (page) => dialog(page).getByRole("list", { name: "Links nach außen" }).getByRole("listitem");
const inDialog = (page, name) => dialog(page).getByRole("button", { name, exact: true });
const upload = async (page, name, content) => {
  const buffer = Buffer.from(content);
  await page.locator('input[type=file][aria-label="Dateien hochladen"]').setInputFiles([{ name, mimeType: "application/octet-stream", buffer }]);
  await entry(page, name).waitFor();
};

async function openFiles(page) {
  await openProject(page, "Stadtfest");
  await page.getByRole("navigation", { name: "Bereiche des Projekts" }).getByRole("link", { name: "Dateien" }).click();
  await place(page, "Dateien");
}

async function createFolder(page, name) {
  await button(page, "Neuer Ordner").click();
  await page.getByRole("dialog").getByLabel("Name").fill(name);
  await button(page, "Anlegen").click();
  await page.getByRole("dialog").waitFor({ state: "detached" });
}

const openAccess = async (page, name) => {
  await button(page, `Zugriff: ${name}`).click();
  await dialog(page).getByRole("heading", { name: "Links nach außen" }).waitFor();
};
const close = async (page) => {
  await inDialog(page, "Schließen").click();
  await dialog(page).waitFor({ state: "detached" });
};
const shareWith = async (page, name) => {
  await dialog(page).getByLabel("Freigeben für").selectOption({ label: name });
  await inDialog(page, "Freigeben").click();
  await people(page).filter({ hasText: name }).waitFor();
};

/** Kim ist Admin, Alex darf ansehen, was für Alex freigegeben ist. */
async function two({ open, server, anotherBrowser }, files = async () => {}) {
  const kim = await open();
  await setUp(kim, server);
  await createProject(kim, { name: "Stadtfest" });
  await createAccount(kim, "Alex");
  // Damit Kim den neuen Namen kennt.
  await kim.reload();
  await openFiles(kim);
  await files(kim);
  await allSent(kim);
  const alex = await (await anotherBrowser()).open();
  await signIn(alex, "Alex");
  await openFiles(alex);
  return { kim, alex };
}

scenario("Freigeben, sehen, zurücknehmen, nicht mehr sehen", async (tools) => {
  const { kim, alex } = await two(tools, (page) => upload(page, "Plan.txt", "Plan"));
  await alex.getByText("Hier liegt noch nichts").waitFor();
  await openAccess(kim, "Plan.txt");
  await inDialog(kim, "Freigeben").click();
  await dialog(kim).getByText("Bitte wähl eine Person aus.").waitFor();
  await shareWith(kim, "Alex");
  await people(kim).getByText("Direkt freigegeben").first().waitFor();
  await entry(alex, "Plan.txt").waitFor();

  // Ohne Recht sieht Alex, wer Zugriff hat, kann aber nichts ändern.
  await openAccess(alex, "Plan.txt");
  await people(alex).filter({ hasText: "Alex" }).waitFor();
  assert.deepEqual(await dialog(alex).getByRole("button").allTextContents(), ["Schließen"]);
  const refused = await alex.evaluate(async () => {
    const address = new URL(document.querySelector('a[href*="files/content"]').href);
    const [project, entry] = ["project", "entry"].map((name) => address.searchParams.get(name));
    const account = localStorage.getItem("account-id");
    const send = async (method, path, body) => {
      const headers = { "content-type": "application/json" };
      return (await fetch(path, { method, headers, body: JSON.stringify(body) })).status;
    };
    return [
      await send("PUT", "api/files/shares", { project, entry, account, enabled: false }),
      await send("POST", "api/files/links", { project, entry }),
    ];
  });
  assert.deepEqual(refused, [403, 403]);
  await close(alex);

  await inDialog(kim, "Zurücknehmen: Alex").click();
  await people(kim).filter({ hasText: "Alex" }).waitFor({ state: "detached" });
  await entry(alex, "Plan.txt").waitFor({ state: "detached" });
}, { serve: serveApp });

scenario("Ein Ordner gibt seinen Inhalt frei, und beim Verschieben steht dort, für wen", async (tools) => {
  const { kim, alex } = await two(tools, async (page) => {
    await createFolder(page, "Licht");
    await upload(page, "Plan.txt", "Plan");
  });
  await openAccess(kim, "Licht");
  await shareWith(kim, "Alex");
  await inDialog(kim, "Link erstellen").click();
  await links(kim).first().waitFor();
  await close(kim);
  await entry(alex, "Licht").waitFor();
  assert.equal(await entry(alex, "Plan.txt").count(), 0);

  await button(kim, "Bearbeiten: Plan.txt").click();
  const edit = kim.getByRole("dialog", { name: "Datei bearbeiten" });
  await edit.getByLabel("Liegt in").selectOption("Licht");
  await edit.getByText("Durch den neuen Ordner freigegeben für: Alex. Ein Link nach außen führt danach auch dorthin.").waitFor();
  await edit.getByRole("button", { name: "Speichern" }).click();
  await edit.waitFor({ state: "detached" });
  await entry(alex, "Licht").getByRole("link").click();
  await entry(alex, "Plan.txt").waitFor();

  await entry(kim, "Licht").getByRole("link").click();
  await place(kim, "Licht");
  await openAccess(kim, "Plan.txt");
  await people(kim).filter({ hasText: "Alex" }).getByText("Über den Ordner „Licht“").waitFor();
  await links(kim).getByText("Über den Ordner „Licht“").waitFor();
  assert.equal(await inDialog(kim, "Zurücknehmen: Alex").count(), 0);
  // Zusätzlich direkt freigegeben bleibt Alex der Zugriff über den Ordner.
  await shareWith(kim, "Alex");
  await inDialog(kim, "Zurücknehmen: Alex").click();
  await kim.getByText("Zurückgenommen. Alex hat über einen Ordner weiter Zugriff.").waitFor();
  await close(kim);

  await button(kim, "Bearbeiten: Plan.txt").click();
  await edit.getByLabel("Liegt in").selectOption("Oberste Ebene");
  await edit.getByText("Nicht mehr freigegeben für: Alex. Ein Link nach außen führt danach nicht mehr dorthin.").waitFor();
  await edit.getByRole("button", { name: "Speichern" }).click();
  await entry(alex, "Plan.txt").waitFor({ state: "detached" });
}, { serve: serveApp });

scenario("Links: offen, mit Passwort, mit Anmeldung, abgelaufen und zurückgenommen", async (tools) => {
  const { kim } = await two(tools, (page) => upload(page, "Plan.txt", "Plan"));
  await tools.context.grantPermissions(["clipboard-read", "clipboard-write"]);
  // Vor dem Kopieren, denn eine neue Seite kann der ersten den Fokus nehmen.
  const guest = await (await tools.anotherBrowser()).context.newPage();
  await kim.bringToFront();
  await openAccess(kim, "Plan.txt");
  const create = async (text) => {
    await inDialog(kim, "Link erstellen").click();
    const row = links(kim).filter({ hasText: text });
    await row.waitFor();
    await row.getByRole("button", { name: "Link kopieren" }).click();
    await kim.getByText("Link kopiert.").waitFor();
    const address = await kim.evaluate(() => navigator.clipboard.readText());
    assert.equal(address, await row.locator("code").textContent());
    return address;
  };
  const kind = (value) => dialog(kim).getByLabel("Wer darf den neuen Link öffnen?").selectOption(value);
  const load = async (page) => {
    const [started] = await Promise.all([page.waitForEvent("download"), page.getByRole("link", { name: /Herunterladen|Laden/ }).click()]);
    assert.equal(await readFile(await started.path(), "utf8"), "Plan");
  };

  const open = await create("Alle, die den Link haben");
  await guest.goto(open);
  await load(guest);

  await kind("Alle mit Link und Passwort");
  await dialog(kim).getByLabel("Passwort, mindestens 8 Zeichen").fill("kurz");
  await inDialog(kim, "Link erstellen").click();
  await dialog(kim).getByText("Das Passwort braucht mindestens 8 Zeichen.").waitFor();
  await dialog(kim).getByLabel("Passwort, mindestens 8 Zeichen").fill("Kabeltrommel");
  await dialog(kim).getByLabel("Gilt bis").fill("2001-01-01");
  await inDialog(kim, "Link erstellen").click();
  await dialog(kim).getByText("Dieser Tag ist schon vorbei.").waitFor();
  await dialog(kim).getByLabel("Gilt bis").fill("2099-12-31");
  const locked = await create("Alle mit Link und Passwort");
  await links(kim).getByText("Gilt bis 31. Dez. 2099 um 23:59 Uhr").waitFor();
  await guest.goto(locked);
  assert.equal(await guest.getByText("Plan.txt").count(), 0);
  await guest.getByLabel("Passwort").fill("Kabeltrommel");
  await button(guest, "Weiter").click();
  await load(guest);

  await kind("Alle, die hier ein Konto haben");
  const internal = await create("Alle, die hier ein Konto haben");
  await guest.goto(internal);
  await guest.getByRole("link", { name: "Anmelden" }).waitFor();
  assert.equal(await guest.getByText("Plan.txt").count(), 0);
  const member = await tools.context.newPage();
  await member.goto(internal);
  await load(member);

  // Zurücknehmen fragt nach und gilt sofort.
  const row = links(kim).filter({ hasText: "Alle, die den Link haben" });
  await row.getByRole("button", { name: "Link zurücknehmen" }).click();
  await row.getByRole("button", { name: "Behalten" }).click();
  await row.getByRole("button", { name: "Link zurücknehmen" }).click();
  await row.getByRole("button", { name: "Ja, zurücknehmen" }).click();
  await row.waitFor({ state: "detached" });
  await guest.goto(open);
  await guest.getByText("Dieser Link gilt nicht.").waitFor();

  await close(kim);
  // Über die Seite endet ein Link frühestens am Ende des Tages.
  const short = await kim.evaluate(async () => {
    const address = new URL(document.querySelector('a[href*="files/content"]').href);
    const [project, entry] = ["project", "entry"].map((name) => address.searchParams.get(name));
    const body = JSON.stringify({ project, entry, expires_at: Date.now() + 1000 });
    const answer = await fetch("api/files/links", { method: "POST", headers: { "content-type": "application/json" }, body });
    return new URL((await answer.json()).path, location.href).href;
  });
  await kim.waitForTimeout(1100);
  await guest.goto(short);
  await guest.getByText("Dieser Link gilt nicht.").waitFor();
  await openAccess(kim, "Plan.txt");
  const expired = links(kim).filter({ hasText: "Abgelaufen am" });
  await expired.waitFor();
  assert.equal(await expired.locator("code").count(), 0);
  await expired.getByRole("button", { name: "Aus der Liste entfernen" }).click();
  await expired.waitFor({ state: "detached" });
}, { serve: serveApp });

scenario("Zugriff passt aufs Handy und sagt ohne Verbindung, was fehlt", async (tools) => {
  const { kim } = await two(tools, async (page) => {
    await createFolder(page, "Licht");
    await upload(page, "Plan.txt", "Plan");
  });
  await kim.evaluate(() => navigator.serviceWorker.ready);
  await assertFitsPhone(kim);
  await openAccess(kim, "Licht");
  await shareWith(kim, "Alex");
  await dialog(kim).getByLabel("Wer darf den neuen Link öffnen?").selectOption("Alle mit Link und Passwort");
  await dialog(kim).getByLabel("Passwort, mindestens 8 Zeichen").fill("Kabeltrommel");
  await inDialog(kim, "Link erstellen").click();
  await links(kim).first().waitFor();
  await inDialog(kim, "Link zurücknehmen").click();
  await assertFitsPhone(kim);

  await tools.server.halt();
  await dialog(kim).getByText(/Wer Zugriff hat, weiß nur der Server/).waitFor({ timeout: 40_000 });
  assert.equal(await inDialog(kim, "Freigeben").count(), 0);
  await close(kim);
  await button(kim, "Bearbeiten: Plan.txt").click();
  await kim.getByLabel("Liegt in").selectOption("Licht");
  await kim.getByText(/lässt sich gerade nicht zeigen/).waitFor();
  await assertFitsPhone(kim);
  await button(kim, "Abbrechen").click();

  // Sobald der Server wieder da ist, lädt das offene Fenster von selbst.
  await button(kim, "Zugriff: Licht").click();
  await dialog(kim).getByText(/Wer Zugriff hat, weiß nur der Server/).waitFor();
  await tools.server.restart();
  await people(kim).filter({ hasText: "Alex" }).waitFor({ timeout: 60_000 });
}, { serve: serveApp, viewport: PHONE });

scenario("Gelöschte und gesperrte Personen stehen nicht zur Auswahl", async (tools) => {
  const page = await tools.open();
  await setUp(page, tools.server);
  await createProject(page, { name: "Stadtfest" });
  for (const name of ["Alex", "Mika", "Zoe"]) await createAccount(page, name);
  await page.reload();
  await openFiles(page);
  await upload(page, "Plan.txt", "Plan");
  await allSent(page);
  await openAccess(page, "Plan.txt");
  // Kim hat die Datei hochgeladen und deshalb schon Zugriff.
  const offers = async (...names) => {
    const options = dialog(page).getByLabel("Freigeben für").getByRole("option");
    assert.deepEqual(await options.allTextContents(), ["Person auswählen", ...names]);
  };
  await offers("Alex", "Mika", "Zoe");
  await shareWith(page, "Mika");
  await shareWith(page, "Zoe");
  await close(page);

  await page.getByRole("navigation", { name: "Hauptmenü" }).getByRole("link", { name: "Personen" }).click();
  await button(page, "Sperren: Mika").click();
  await page.getByRole("dialog").getByRole("button", { name: "Sperren" }).click();
  await button(page, "Entsperren: Mika").waitFor();
  await button(page, "Löschen: Zoe").click();
  await page.getByRole("dialog").getByRole("button", { name: "Löschen" }).click();
  // Den Hinweis dazu kann „Abgleich fertig.“ gleich wieder ersetzen.
  await button(page, "Löschen: Zoe").waitFor({ state: "detached" });
  await page.reload();
  await openFiles(page);
  await allSent(page);

  // Mit dem Konto von Zoe ist auch die Freigabe weg, die für Mika bleibt.
  await openAccess(page, "Plan.txt");
  await people(page).filter({ hasText: "Mika" }).getByText("Gerade gesperrt").waitFor();
  assert.equal(await people(page).filter({ hasText: "Zoe" }).count(), 0);
  await offers("Alex");
  await button(page, "Zurücknehmen: Mika").click();
  await people(page).filter({ hasText: "Mika" }).waitFor({ state: "detached" });
  await offers("Alex");
}, { serve: serveApp });

scenario("Das Fenster sagt, welches Recht zum Freigeben oder für Links fehlt", async (tools) => {
  const { kim, alex } = await two(tools, async (kim) => {
    await createAccount(kim, "Mika");
    await upload(kim, "Plan.txt", "Plan");
    await openAccess(kim, "Plan.txt");
    await inDialog(kim, "Link erstellen").click();
    await links(kim).waitFor();
    await close(kim);
  });
  const missing = (name) => dialog(alex).getByText(`das Recht „${name}“`);
  for (const [right, enabled] of [["view_all_files", true], ["write_files", true], ["download_files", false]]) {
    await grant(kim, "Alex", right, enabled);
  }
  await alex.reload();
  // Personen gehen weiter, Links nicht.
  await openAccess(alex, "Plan.txt");
  await missing("Dateien herunterladen").waitFor();
  await links(alex).waitFor();
  assert.equal(await inDialog(alex, "Link erstellen").count(), 0);
  assert.equal(await inDialog(alex, "Link zurücknehmen").count(), 0);
  await shareWith(alex, "Mika");
  await close(alex);

  await grant(kim, "Alex", "write_files", false);
  await alex.reload();
  await openAccess(alex, "Plan.txt");
  await missing("Dateien schreiben").waitFor();
  assert.equal(await missing("Dateien herunterladen").count(), 0);
  await people(alex).filter({ hasText: "Mika" }).waitFor();
  assert.equal(await inDialog(alex, "Freigeben").count(), 0);
  assert.equal(await inDialog(alex, "Zurücknehmen").count(), 0);
}, { serve: serveApp });

scenario("Der Zugriff wartet, bis der Server die Datei oder den Ordner kennt", async (tools) => {
  await two(tools, async (kim) => {
    // Hält auf Wunsch auf, was der Browser beim Abgleich sendet.
    let held;
    await kim.routeWebSocket(/api\/sync/, (socket) => {
      const server = socket.connectToServer();
      socket.onMessage((message) => (held ? held.push([server, message]) : server.send(message)));
    });
    // Erst neue Verbindungen laufen darüber.
    await kim.reload();
    await kim.getByText("Verbunden", { exact: true }).waitFor();
    for (const [name, create, hint] of [
      ["Plan.txt", () => upload(kim, "Plan.txt", "Plan"), "Das geht, sobald die Datei beim Server ist."],
      ["Licht", () => createFolder(kim, "Licht"), "Das geht, sobald der Ordner beim Server ist."],
    ]) {
      await allSent(kim);
      held = [];
      await create();
      await button(kim, `Zugriff: ${name}`).click();
      await dialog(kim).getByText(hint).waitFor();
      assert.equal(await dialog(kim).getByText("Nicht gefunden").count(), 0);
      const messages = held;
      held = undefined;
      assert.notEqual(messages.length, 0);
      for (const [server, message] of messages) server.send(message);
      await dialog(kim).getByRole("heading", { name: "Links nach außen" }).waitFor();
      await close(kim);
    }
  });
}, { serve: serveApp });
