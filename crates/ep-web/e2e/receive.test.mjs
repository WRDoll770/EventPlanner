// Klicktests für „Empfangen“ in der Desktop-App. Sie ist hier nur nachgestellt.
import assert from "node:assert/strict";

import { assertFitsPhone, button, heading, nav, scenario } from "./browser.mjs";

const KIM = "a".repeat(32);
const LINK = "http://192.168.1.7:8481/s/3deda66706db505be359a17cf3315c45";
const FILM = { id: "1", name: "Film.mov", sender: "Alex", folder: "/Musterordner", size: 1000, loaded: 420, state: "loading", delete_at: null };

/** Öffnet die Seite wie die Desktop-App ohne Server. `answers` kommen nacheinander auf „Laden“. */
async function openApp(anotherBrowser, files = [], answers = []) {
  const app = await anotherBrowser();
  await app.context.addInitScript(({ KIM, files, answers }) => {
    const now = { version: 1, folder: "/Musterordner", files };
    let waiting = [];
    window.calls = [];
    window.show = (files, folder = now.folder) => {
      Object.assign(now, { files, folder, version: now.version + 1 });
      waiting.forEach((go) => go());
      waiting = [];
    };
    const nothing = { entries: [], decisions: [], device: KIM, author: KIM, may_resolve: true, resolves_in: {}, names: {}, absent: {}, hidden_bookings: "[]", done: true };
    const commands = {
      overview: ({ seen }) => (seen === 1 ? new Promise(() => {}) : { version: 1, data: 0, place: "local" }),
      load: () => nothing,
      load_local: () => nothing,
      received: async ({ seen }) => {
        if (seen === now.version) await new Promise((go) => waiting.push(go));
        return structuredClone(now);
      },
      choose_receive_folder: () => {
        window.show(now.files, "/Musterordner/Location");
        return null;
      },
      receive: () => {
        const answer = answers.shift();
        if (answer.error) throw answer.error;
        return answer;
      },
      act_on_received: () => null,
      find_update: () => null,
    };
    const invoke = async (command, args) => {
      if (!commands[command]) throw `${command} fehlt`;
      if (["receive", "act_on_received"].includes(command)) window.calls.push(args.request ?? args);
      return commands[command](args);
    };
    window.__TAURI__ = { core: { invoke } };
  }, { KIM, files, answers });
  const page = await app.open();
  await nav(page, "Empfangen");
  await heading(page, "Empfangen").waitFor();
  return page;
}

const show = (page, ...files) => page.evaluate((files) => window.show(files), files);
const calls = (page) => page.evaluate(() => window.calls.splice(0));
const called = (page, count) => page.waitForFunction((count) => window.calls.length === count, count);
const text = (page, text) => page.getByText(text).waitFor();

scenario("Link einfügen, Passwort nachreichen und unverschlüsselt nur nach Rückfrage", async ({ anotherBrowser }) => {
  const answers = [{ error: "Das ist kein Link." }, "unencrypted", "unencrypted", "needs_password", "wrong_password", "started"];
  const page = await openApp(anotherBrowser, [], answers);
  const link = page.getByLabel("Link", { exact: true });
  const password = page.getByLabel("Passwort vom Absender");
  const load = button(page, "Laden");
  await load.click();
  await text(page, "Bitte füg den Link ein.");
  assert.equal(await password.count(), 0);

  await link.fill("Hallo");
  await load.click();
  await text(page, "Das ist kein Link.");
  await button(page, "Anderen Ordner wählen").click();
  await text(page, "/Musterordner/Location");
  await page.getByLabel("Wie lange behalten?").selectOption("1 Tag");
  await text(page, "Danach löscht die App ihre Kopie.");

  await link.fill(LINK);
  await load.click();
  await text(page, "Diese Verbindung ist nicht verschlüsselt.");
  await assertFitsPhone(page);
  // Auch die Eingabetaste stimmt nicht aus Versehen zu.
  await link.press("Enter");
  await button(page, "Abbrechen").click();
  await load.click();
  await button(page, "Trotzdem laden").click();
  await password.waitFor();
  await load.click();
  await text(page, "Bitte gib das Passwort ein.");
  await password.fill("falsch");
  await load.click();
  await text(page, "Das Passwort ist falsch.");
  await password.fill("Nebel");
  await load.click();
  await text(page, "Die App lädt.");
  assert.equal(await link.inputValue(), "");
  assert.equal(await password.count(), 0);

  const request = { link: LINK, password: null, keep_ms: 86_400_000, may_be_unencrypted: false };
  assert.deepEqual(await calls(page), [
    { ...request, link: "Hallo", keep_ms: null },
    request,
    request,
    { ...request, may_be_unencrypted: true },
    { ...request, may_be_unencrypted: true, password: "falsch" },
    { ...request, may_be_unencrypted: true, password: "Nebel" },
  ]);
}, { viewport: { width: 360, height: 740 } });

scenario("Die Zustimmung gilt nur für den einen Link", async ({ anotherBrowser }) => {
  const page = await openApp(anotherBrowser, [], ["unencrypted", "needs_password", "started"]);
  const link = page.getByLabel("Link", { exact: true });
  await link.fill(LINK);
  await button(page, "Laden").click();
  await button(page, "Trotzdem laden").click();
  // Die Seite springt selbst in dieses Feld. Käme das erst beim Ausfüllen des Links, landete
  // er im Passwort.
  await page.locator("#receive-password:focus").waitFor();
  await page.getByLabel("Passwort vom Absender").fill("Nebel");
  await link.fill(`${LINK}/0`);
  await button(page, "Laden").click();
  await text(page, "Die App lädt.");
  const last = (await calls(page)).at(-1);
  assert.deepEqual([last.password, last.may_be_unencrypted], [null, false]);
});

scenario("Stand, Unterbrechung und Abbrechen", async ({ anotherBrowser }) => {
  const page = await openApp(anotherBrowser, [FILM]);
  await text(page, "42 %, 420 Bytes von 1,0 KB");
  await text(page, "auch nach einem Neustart");
  await assertFitsPhone(page);
  await show(page, { ...FILM, loaded: 900, state: { interrupted: "Das Gerät ist weg." } });
  await text(page, "Unterbrochen, die App versucht es weiter. Das Gerät ist weg.");
  await text(page, "90 %");
  await button(page, "Jetzt weiterladen: Film.mov").click();

  await button(page, "Abbrechen: Film.mov").click();
  await text(page, "geht dabei verloren");
  await button(page, "Zurück").click();
  await button(page, "Abbrechen: Film.mov").click();
  await button(page, "Laden abbrechen").click();
  await called(page, 2);
  assert.deepEqual(await calls(page), [{ id: "1", action: "retry" }, { id: "1", action: "cancel" }]);

  await show(page, { ...FILM, loaded: 1000, state: "done", delete_at: Date.now() + 3_600_000 });
  await text(page, /Die Datei entspricht genau dem Original. Die App löscht sie am .* Uhr\./);
  assert.equal(await page.getByRole("progressbar").count(), 0);
  // Verschwände sie aus der Liste, bliebe sie für immer liegen.
  assert.equal(await button(page, "Aus der Liste nehmen: Film.mov").count(), 0);
  await button(page, "Dauerhaft behalten: Film.mov").click();
  await show(page, { ...FILM, loaded: 1000, state: "done" });
  await button(page, "Aus der Liste nehmen: Film.mov").click();
  await button(page, "Datei löschen: Film.mov").click();
  await button(page, "Datei löschen").click();
  await called(page, 3);
  assert.deepEqual((await calls(page)).map(({ action }) => action), ["keep", "forget", "delete"]);
}, { viewport: { width: 360, height: 740 } });

scenario("Vor dem Löschen einer veränderten Datei fragt die App auf jeder Seite", async ({ anotherBrowser }) => {
  const page = await openApp(anotherBrowser);
  await nav(page, "Material");
  const changed = { ...FILM, loaded: 1000, state: "changed", delete_at: 1 };
  const plan = { ...changed, id: "2", name: "Plan.pdf" };
  await show(page, changed, plan);
  const question = page.getByRole("dialog", { name: "Veränderte Datei löschen?" });
  await question.getByText("„Film.mov“ soll gelöscht werden.").waitFor();
  assert.equal(await page.evaluate(() => document.activeElement.textContent), "Behalten");
  // Wer das Fenster nur schließt, hat nichts entschieden.
  await page.keyboard.press("Escape");
  await question.getByText("„Plan.pdf“ soll gelöscht werden.").waitFor();
  await question.getByRole("button", { name: "Trotzdem löschen" }).click();
  await question.waitFor({ state: "detached" });
  assert.deepEqual(await calls(page), [{ id: "2", action: "delete_changed" }]);

  await nav(page, "Empfangen");
  await page.getByText("Soll gelöscht werden, ist aber verändert.").first().waitFor();
  await button(page, "Behalten: Film.mov").click();
  await called(page, 1);
  assert.deepEqual(await calls(page), [{ id: "1", action: "keep" }]);
});

scenario("Das Formular steht in einer Flucht, der Knopf neben dem Ordner", async ({ anotherBrowser }) => {
  const page = await openApp(anotherBrowser);
  const box = (locator) => locator.boundingBox();
  const link = await box(page.getByLabel("Link", { exact: true }));
  const keep = await box(page.getByLabel("Wie lange behalten?"));
  const folder = await box(page.getByText("/Musterordner", { exact: true }));
  const choose = await box(button(page, "Anderen Ordner wählen"));
  const near = (one, other) => assert.ok(Math.abs(one - other) <= 1, `${one} und ${other}`);
  for (const field of [keep, folder]) near(field.x, link.x);
  for (const field of [keep, choose]) near(field.x + field.width, link.x + link.width);
  near(folder.y, choose.y);
  near(folder.height, choose.height);
});

scenario("Im Browser gibt es die Seite nicht", async ({ open }) => {
  const page = await open("#/empfangen");
  await text(page, "Das geht nur in der Desktop-App.");
  assert.equal(await page.getByRole("navigation").getByText("Empfangen").count(), 0);
});
