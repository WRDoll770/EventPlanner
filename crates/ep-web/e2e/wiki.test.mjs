import assert from "node:assert/strict";
import { assertFitsPhone, button, createAccount, grant, heading, scenario, serveApp, setUp, signIn } from "./browser.mjs";

const link = (page, name) => page.getByRole("main").getByRole("link", { name, exact: true });
const dialog = (page) => page.getByRole("dialog");
const openWiki = (page) => page.getByRole("navigation", { name: "Hauptmenü" }).getByRole("link", { name: "Wiki" }).click();

async function save(page, name = "Speichern") {
  await button(page, name).click();
  await dialog(page).waitFor({ state: "detached" });
}

async function createPage(page, title, text = "") {
  await openWiki(page);
  await button(page, "Neue Seite").click();
  await page.getByLabel("Titel", { exact: true }).fill(title);
  await page.getByLabel("Text", { exact: true }).fill(text);
  await save(page, "Anlegen");
  await heading(page, title).waitFor();
}

async function edit(page, { title, text }) {
  await button(page, "Bearbeiten").click();
  if (title !== undefined) await page.getByLabel("Titel", { exact: true }).fill(title);
  if (text !== undefined) await page.getByLabel("Text", { exact: true }).fill(text);
}

scenario("Seite ohne Netz ändern, neu laden, wieder verbinden", async ({ open, context }) => {
  const page = await open();
  await page.evaluate(() => navigator.serviceWorker.ready);
  await createPage(page, "Hazer", "# Vorbereiten\n\n1. Fluid **prüfen**\n2. Strom an");
  await page.getByRole("heading", { level: 2, name: "Vorbereiten" }).waitFor();
  assert.equal(await page.locator(".markdown ol > li").count(), 2);

  await context.setOffline(true);
  await edit(page, { text: "Erst lüften" });
  await save(page);
  await page.reload();
  await page.getByText("Erst lüften").waitFor();
  await context.setOffline(false);
  await page.reload();
  await heading(page, "Hazer").waitFor();
  await page.getByText("Erst lüften").waitFor();
});

scenario("eingefügtes HTML und Skripte werden nicht ausgeführt", async ({ open }) => {
  const page = await open();
  const requests = [];
  page.on("request", (request) => requests.push(request.url()));
  const attack = [
    "<script>window.hacked = 1</script>",
    "",
    '<img src=x onerror="window.hacked = 1"> <svg onload="window.hacked = 1"></svg>',
    "",
    '<iframe srcdoc="<script>parent.hacked = 1</script>"></iframe>',
    "",
    "[klick](javascript:window.hacked=1) [daten](data:text/html,x) ![bild](https://example.com/bild.png)",
  ].join("\n");
  await openWiki(page);
  await button(page, "Neue Seite").click();
  await page.getByLabel("Titel", { exact: true }).fill("<b>Titel</b>");
  await page.getByLabel("Text", { exact: true }).fill(attack);
  await button(page, "Vorschau").click();
  await page.locator(".preview").getByText("<script>window.hacked = 1</script>").waitFor();
  await save(page, "Anlegen");
  await heading(page, "<b>Titel</b>").waitFor();
  await page.getByText("<script>window.hacked = 1</script>").waitFor();
  await link(page, "Verlauf").click();
  await page.getByRole("button", { name: /^Ansehen/ }).click();
  await page.locator(".old").waitFor();

  assert.equal(await page.locator("main").locator("script, img, svg, iframe, b b").count(), 0);
  assert.deepEqual(await page.locator(".old a").evaluateAll((all) => all.map((one) => one.href)), ["https://example.com/bild.png"]);
  assert.equal(await page.evaluate(() => window.hacked), undefined);
  assert.deepEqual(requests.filter((url) => url.includes("example.com")), []);
});

scenario("Links überstehen das Umbenennen und zeigen, wenn die Seite fehlt", async ({ open }) => {
  const page = await open();
  await createPage(page, "Hazer [neu]");
  await openWiki(page);
  await button(page, "Neue Seite").click();
  await page.getByLabel("Titel", { exact: true }).fill("Aufbau");
  await page.getByLabel("Text", { exact: true }).fill("Siehe  dort");
  // Eingefügt wird am Cursor, hier nach „Siehe “.
  await page.getByLabel("Text", { exact: true }).evaluate((input) => input.setSelectionRange(6, 6));
  assert.equal(await button(page, "Einfügen").isDisabled(), true);
  await page.getByLabel("Seite zum Verlinken").selectOption({ label: "Hazer [neu]" });
  await button(page, "Einfügen").click();
  await page.keyboard.type("!");
  await save(page, "Anlegen");
  await page.locator(".markdown").getByText("Siehe Hazer [neu]! dort").waitFor();

  await link(page, "Hazer [neu]").click();
  await heading(page, "Hazer [neu]").waitFor();
  await edit(page, { title: "Nebelmaschine" });
  await save(page);
  await heading(page, "Nebelmaschine").waitFor();
  await openWiki(page);
  await page.getByRole("link", { name: /^Aufbau/ }).click();
  await link(page, "Hazer [neu]").click();
  await heading(page, "Nebelmaschine").waitFor();

  await button(page, "Löschen").click();
  await dialog(page).getByText("Eine andere Seite verlinkt noch darauf.").waitFor();
  await dialog(page).getByRole("button", { name: "Löschen" }).click();
  await heading(page, "Wiki").waitFor();
  await page.getByRole("link", { name: /^Aufbau/ }).click();
  await page.getByText("(Seite fehlt)").waitFor();
  await link(page, "Hazer [neu]").click();
  await heading(page, "Diese Seite gibt es hier nicht").waitFor();
});

scenario("frühere Fassungen ansehen und zurückholen", async ({ open }) => {
  const page = await open();
  await createPage(page, "Hazer", "erste Fassung");
  await edit(page, { title: "Nebel", text: "zweite Fassung" });
  await save(page);
  await link(page, "Verlauf").click();
  await heading(page, "Verlauf von „Nebel“").waitFor();
  assert.equal(await page.getByRole("listitem").count(), 4);
  assert.equal(await page.getByText("gilt jetzt").count(), 2);

  const first = page.getByRole("listitem").filter({ has: button(page, /^Zurückholen: Text/) });
  await first.getByRole("button", { name: /^Ansehen/ }).click();
  await first.getByText("erste Fassung").waitFor();
  await first.getByRole("button", { name: /^Zurückholen/ }).click();
  await page.getByText("Frühere Fassung zurückgeholt.").waitFor();
  assert.equal(await page.getByRole("listitem").count(), 5);
  // Der Knopf ist weg, der Fokus springt zur Überschrift statt an den Anfang.
  assert.equal(await page.evaluate(() => document.activeElement.tagName), "H1");
  await page.getByRole("button", { name: "Zurückholen: Titel: „Hazer“" , exact: false }).click();
  await heading(page, "Verlauf von „Hazer“").waitFor();
  await link(page, "Zurück zur Seite").click();
  await heading(page, "Hazer").waitFor();
  await page.getByText("erste Fassung").waitFor();
});

scenario("zwei Tabs überschreiben sich nicht unbemerkt im Wiki", async ({ open }) => {
  const page = await open();
  await createPage(page, "Hazer", "Anfang");
  const other = await open(new URL(page.url()).hash);
  for (const tab of [page, other]) await button(tab, "Bearbeiten").click();
  await other.getByLabel("Text", { exact: true }).fill("von drüben");
  await save(other);
  await page.getByLabel("Text", { exact: true }).fill("von hier");
  await button(page, "Speichern").click();
  await page.getByText("die Seite wurde inzwischen geändert").waitFor();
  await page.getByText("Den anderen Text ansehen").click();
  await dialog(page).getByText("von drüben").waitFor();
  await save(page);
  await other.getByText("von hier").waitFor();
  await link(page, "Verlauf").click();
  // Der überschriebene Text ist noch da.
  await page.getByRole("button", { name: /^Ansehen/ }).nth(1).click();
  await page.locator(".old").getByText("von drüben").waitFor();

  // Drüben gelöscht, während hier jemand schreibt: Der Text bleibt stehen.
  await link(page, "Zurück zur Seite").click();
  await edit(page, { text: "zu spät" });
  await button(other, "Löschen").click();
  await dialog(other).getByRole("button", { name: "Löschen" }).click();
  await dialog(other).waitFor({ state: "detached" });
  await button(page, "Speichern").click();
  await page.getByText("Die Seite wurde inzwischen gelöscht.").waitFor();
  assert.equal(await page.getByLabel("Text", { exact: true }).inputValue(), "zu spät");
});

scenario("scheitert das Speichern, geht im Wiki nichts verloren", async ({ open }) => {
  const page = await open();
  await createPage(page, "Hazer", "alt");
  await edit(page, { text: "neu" });
  await save(page);
  await page.evaluate(() => {
    IDBObjectStore.prototype.add = () => { throw new DOMException("voll", "QuotaExceededError"); };
  });
  await edit(page, { text: "noch neuer" });
  await button(page, "Speichern").click();
  await page.getByText(/^Nicht gespeichert\./).waitFor();
  assert.equal(await page.getByLabel("Text", { exact: true }).inputValue(), "noch neuer");
  await page.keyboard.press("Escape");
  await button(page, "Verwerfen").click();
  await link(page, "Verlauf").click();
  await page.getByRole("button", { name: /^Zurückholen/ }).click();
  await page.getByText(/^Nicht zurückgeholt\./).waitFor();
});

scenario("suchen und falsche Eingaben im Wiki", async ({ open }) => {
  const page = await open();
  await openWiki(page);
  await page.getByText("Noch keine Seite").waitFor();
  await button(page, "Neue Seite").click();
  await button(page, "Vorschau").click();
  await button(page, "Anlegen").click();
  await page.getByText("Bitte gib einen Titel ein.").waitFor();
  assert.equal(await page.getByLabel("Titel", { exact: true }).evaluate((input) => input === document.activeElement), true);
  await page.keyboard.press("Escape");
  await dialog(page).waitFor({ state: "detached" });

  await createPage(page, "Aufbau", "Erst der **Neb**el, dann Licht");
  await createPage(page, "Nebel", "Fluid nachfüllen");
  await openWiki(page);
  await heading(page, "Wiki").waitFor();
  const titles = page.locator("main .row b");
  assert.deepEqual(await titles.allTextContents(), ["Aufbau", "Nebel"]);
  await page.getByLabel("Wiki durchsuchen").fill("nebel");
  await page.waitForFunction(() => document.querySelector("main .row b")?.textContent === "Nebel");
  assert.deepEqual(await titles.allTextContents(), ["Nebel", "Aufbau"]);
  await page.getByLabel("Wiki durchsuchen").fill("video");
  await page.getByText("Keine Seite passt dazu.").waitFor();
});

scenario("Wiki passt auf ein Handy", async ({ open }) => {
  const page = await open();
  await createPage(page, "Nebelmaschinenbedienungsanleitung", [
    "# Überschrift", "", "| Gerät | Fluid | Leistung | Bemerkung | Standort |", "|---|---|---|---|---|",
    "| Hazer | Wasser | 1500 W | Vorheizen | Regal 4 |", "", "```", "x".repeat(200), "```", "", "y".repeat(200),
    "", "> Hinweis", "", "https://example.com/" + "z".repeat(100),
  ].join("\n"));
  const overflow = () => page.evaluate(() => document.documentElement.scrollWidth - innerWidth);
  assert.equal(await overflow(), 0);
  await createPage(page, "Zweite");
  await assertFitsPhone(page);
  await button(page, "Bearbeiten").click();
  await assertFitsPhone(page);
  await page.getByText("So formatierst du").click();
  await assertFitsPhone(page);
  await page.keyboard.press("Escape");
  await edit(page, { text: "Neu" });
  await save(page);
  await link(page, "Verlauf").click();
  await heading(page, "Verlauf von „Zweite“").waitFor();
  await assertFitsPhone(page);
}, { viewport: { width: 360, height: 640 }, hasTouch: true, isMobile: true });

scenario("gelöschte Seite kommt unter „Gelöschtes“ mit Text und Links zurück", async ({ open }) => {
  const page = await open();
  await createPage(page, "Hazer", "Erst lüften");
  const address = new URL(page.url()).hash;
  await createPage(page, "Aufbau", `Siehe [Hazer](${address})`);
  await link(page, "Hazer").click();
  await heading(page, "Hazer").waitFor();
  await button(page, "Löschen").click();
  await dialog(page).getByText("Unter „Gelöschtes“ kannst du sie wiederherstellen.").waitFor();
  await dialog(page).getByRole("button", { name: "Löschen" }).click();
  await dialog(page).waitFor({ state: "detached" });
  await page.getByRole("navigation", { name: "Hauptmenü" }).getByRole("link", { name: "Gelöschtes" }).click();
  await page.locator(".row.deleted").getByText("Wiki-Seite").waitFor();
  await button(page, "Wiederherstellen: Hazer").click();
  await page.getByText("Hier ist nichts").waitFor();
  await openWiki(page);
  await page.getByRole("link", { name: /^Aufbau/ }).click();
  await link(page, "Hazer").click();
  await page.getByText("Erst lüften").waitFor();
});

scenario("Wiki offline ändern, wieder verbinden, und das Recht prüft der Server", async ({ open, server, anotherBrowser }) => {
  const page = await open();
  await setUp(page, server);
  await createPage(page, "Hazer", "alt");
  await createAccount(page, "Alex");
  const allSent = (one) => one.getByText("Alles ist auf dem Server").waitFor();
  await allSent(page);

  // Alex verliert das Recht zu schreiben, und die Seite weiß noch nichts davon.
  await grant(page, "Alex", "edit_wiki");
  const alex = await (await anotherBrowser()).open();
  await signIn(alex, "Alex");
  await openWiki(alex);
  await alex.getByRole("main").getByRole("link", { name: /^Hazer/ }).click();
  await alex.getByText("alt", { exact: true }).waitFor();
  await grant(page, "Alex", "edit_wiki", false);
  await edit(alex, { text: "nicht erlaubt" });
  await save(alex);
  const refused = alex.getByRole("region", { name: "Abgelehnte Änderungen" });
  await refused.getByText("Wiki-Seite. Dafür fehlt das Recht „Wiki schreiben“.").waitFor();
  await refused.getByText("Text: nicht erlaubt").waitFor();
  await alex.getByText("alt", { exact: true }).waitFor();
  await refused.getByRole("button", { name: "Löschen: Hazer" }).click();
  await refused.waitFor({ state: "detached" });

  // Mit dem Recht kommt an, was ohne Verbindung entstanden ist.
  await grant(page, "Alex", "edit_wiki");
  await server.halt();
  await alex.getByText("Offline").waitFor();
  await edit(alex, { text: "Erst lüften" });
  await save(alex);
  await alex.getByText("wartet auf den Server").waitFor();
  await server.restart();
  for (const one of [alex, page]) await one.evaluate(() => dispatchEvent(new Event("online")));
  await allSent(alex);
  await page.getByText("Erst lüften").waitFor();
}, { serve: serveApp });
