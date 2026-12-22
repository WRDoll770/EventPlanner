import assert from "node:assert/strict";
import { assertFitsPhone, button, createProject, heading, scenario } from "./browser.mjs";

const nav = (page, name) => page.getByRole("navigation", { name: "Hauptmenü" }).getByRole("link", { name }).click();
const row = (page, name) => page.locator(".row.deleted").filter({ hasText: name });

async function createStock(page, title) {
  await nav(page, "Material");
  await button(page, "Neues Material").click();
  await page.getByLabel("Titel", { exact: true }).fill(title);
  await page.getByLabel("Stückzahl").fill("10");
  await button(page, "Anlegen").click();
  await page.getByRole("dialog").waitFor({ state: "detached" });
}

/** Löscht das Projekt oder Material, dessen Seite offen ist. */
async function remove(page) {
  await button(page, "Löschen").click();
  await page.getByRole("dialog").getByText("Unter „Gelöschtes“ kannst du es wiederherstellen.").waitFor();
  await page.getByRole("dialog").getByRole("button", { name: "Löschen" }).click();
  await page.getByRole("dialog").waitFor({ state: "detached" });
}

async function restore(page, name) {
  await button(page, `Wiederherstellen: ${name}`).click();
  await page.getByRole("status").getByText(`„${name}“ ist wiederhergestellt.`).waitFor();
}

/** Bearbeitet die gespeicherten Änderungen direkt, als kämen sie von anderen Geräten. */
const editStored = (page, edit) => page.evaluate((source) => new Promise((resolve, reject) => {
  const edit = eval(source);
  const opening = indexedDB.open("event-planner");
  opening.onsuccess = () => {
    const transaction = opening.result.transaction("changes", "readwrite");
    const store = transaction.objectStore("changes");
    store.getAll().onsuccess = ({ target: { result } }) => {
      for (const change of edit(result.map((text) => JSON.parse(text)))) store.add(JSON.stringify(change));
    };
    transaction.oncomplete = () => { opening.result.close(); resolve(); };
    transaction.onabort = reject;
  };
}), String(edit));

scenario("ein Projekt kommt ohne Netz mit allen Angaben und Packliste zurück", async ({ open, server, context }) => {
  const page = await open();
  await page.evaluate(() => navigator.serviceWorker.ready);
  await createStock(page, "Hazer");
  await nav(page, "Projekte");
  await createProject(page, { name: "Winterklang", location: "Stadthalle" });
  await button(page, "Bearbeiten").click();
  await page.getByLabel("Notiz").fill("Strom ab 8 Uhr");
  await button(page, "Speichern").click();
  await button(page, "Material einplanen").click();
  await page.getByRole("dialog").getByLabel("Hazer").fill("2");
  await button(page, "Einplanen").click();
  await page.getByRole("dialog").waitFor({ state: "detached" });

  await server.stop();
  await context.setOffline(true);
  await remove(page);
  await page.getByText("Noch kein Projekt").waitFor();
  await page.reload();
  await nav(page, "Gelöschtes");
  await row(page, "Winterklang").getByText("Projekt, Stadthalle, 14. bis 18. Jan. 2027").waitFor();
  await row(page, "Winterklang").getByText(/^Gelöscht am \d+\. \S+ \d{4} um \d+:\d\d Uhr in diesem Browser$/).waitFor();
  assert.equal(await page.getByText("Jemand hat es noch geändert").count(), 0);
  await restore(page, "Winterklang");
  await page.getByText("Hier ist nichts").waitFor();
  // Wer mit der Tastatur arbeitet, bleibt auf dieser Seite.
  assert.equal(await heading(page, "Gelöschtes").evaluate((h1) => h1 === document.activeElement), true);

  await nav(page, "Projekte");
  await page.reload();
  await page.getByRole("link", { name: /Winterklang/ }).click();
  await page.getByRole("definition").getByText("Stadthalle").waitFor();
  await page.getByText("14. bis 18. Jan. 2027 (5 Tage)").waitFor();
  await page.getByText("Strom ab 8 Uhr").waitFor();
  await page.getByRole("link", { name: "Packliste", exact: true }).click();
  await button(page, "Menge ändern: Hazer").waitFor();
});

scenario("Material, Gerät und Eintrag der Packliste zurückholen, auf dem Handy", async ({ open }) => {
  const page = await open();
  await nav(page, "Gelöschtes");
  await page.getByText("Hier ist nichts").waitFor();
  await createStock(page, "LED Spot");
  await page.getByRole("link", { name: /LED Spot/ }).click();
  await button(page, "Gerät erfassen").click();
  await page.getByLabel("Seriennummer").fill("BEISPIEL-1");
  await button(page, "Speichern").click();
  await button(page, "Gerät bearbeiten: BEISPIEL-1").click();
  await page.getByRole("dialog").getByRole("button", { name: "Löschen" }).click();
  await page.getByRole("dialog").getByText("Die Stückzahl des Materials bleibt gleich.").waitFor();
  await page.getByRole("dialog").getByRole("button", { name: "Löschen" }).click();
  await page.getByRole("dialog").waitFor({ state: "detached" });

  await nav(page, "Projekte");
  await createProject(page, { name: "Gala" });
  const plan = async (quantity) => {
    await button(page, "Material einplanen").click();
    await page.getByRole("dialog").getByLabel("LED Spot").fill(quantity);
    await button(page, "Einplanen").click();
    await page.getByRole("dialog").waitFor({ state: "detached" });
  };
  await plan("4");
  await page.getByRole("link", { name: "Packliste", exact: true }).click();
  await button(page, "Menge ändern: LED Spot").click();
  await button(page, "Von der Liste nehmen").click();
  await page.getByRole("status").getByText("Von der Packliste genommen.").waitFor();
  await plan("2");

  await nav(page, "Gelöschtes");
  await row(page, "LED Spot").getByText("Packliste von Gala, 4 Stück").waitFor();
  await page.getByText("Inzwischen stehen dort schon wieder 2 Stück.").waitFor();
  await row(page, "BEISPIEL-1").getByText("Einzelnes Gerät von LED Spot").waitFor();
  await assertFitsPhone(page);

  // Ohne das Material steht auch sein Gerät nicht zur Wahl.
  await nav(page, "Material");
  await page.getByRole("link", { name: /LED Spot/ }).click();
  await remove(page);
  await nav(page, "Gelöschtes");
  await page.getByText("Material, 10 Stück, Ohne Standort").waitFor();
  assert.equal(await row(page, "BEISPIEL-1").count(), 0);
  await restore(page, "LED Spot");
  await restore(page, "BEISPIEL-1");
  await restore(page, "LED Spot");
  await page.getByText("Hier ist nichts").waitFor();

  await nav(page, "Material");
  await page.getByText("Eingeplant: 6 × Gala").waitFor();
  await page.getByRole("link", { name: /LED Spot/ }).click();
  await button(page, "Gerät bearbeiten: BEISPIEL-1").waitFor();
}, { viewport: { width: 360, height: 640 }, hasTouch: true, isMobile: true });

scenario("Hinweis auf eine Änderung, die beim Löschen niemand kannte", async ({ open }) => {
  const page = await open();
  await createProject(page, { name: "Gala" });
  await remove(page);
  await editStored(page, (changes) => {
    const rename = changes.find((change) => change.action.set?.field === "name");
    return [{
      ...rename,
      id: "0".repeat(31) + "1",
      device: "0".repeat(31) + "2",
      time: rename.time + 60_000,
      seen: [rename.id],
      action: { set: { field: "name", value: { text: "Gala Nord" } } },
    }];
  });
  await page.reload();
  await nav(page, "Gelöschtes");
  await row(page, "Gala Nord").getByText("Jemand hat es noch geändert, ohne vom Löschen zu wissen.").waitFor();
  await restore(page, "Gala Nord");
  await nav(page, "Projekte");
  await page.getByRole("link", { name: /Gala Nord/ }).waitFor();
});

scenario("zwei Tabs und ein voller Speicher", async ({ open }) => {
  const page = await open();
  await createProject(page, { name: "Gala" });
  await remove(page);
  await nav(page, "Gelöschtes");
  const other = await open("#/geloeschtes");

  await page.evaluate(() => {
    const add = IDBObjectStore.prototype.add;
    IDBObjectStore.prototype.add = function () {
      IDBObjectStore.prototype.add = add;
      throw new DOMException("voll", "QuotaExceededError");
    };
  });
  await button(page, "Wiederherstellen: Gala").click();
  await page.getByText("Nicht wiederhergestellt. Der Speicher für diese Seite ist voll.").waitFor();
  await restore(page, "Gala");
  assert.equal(await page.getByRole("alert").count(), 0);
  // Der andere Tab erfährt es von selbst.
  await other.getByText("Hier ist nichts").waitFor();
});

scenario("Aufgaben und Teile des Plans kommen mit einem Klick zurück", async ({ open }) => {
  const page = await open();
  const closed = () => page.getByRole("dialog").waitFor({ state: "detached" });
  const save = async () => { await button(page, "Speichern").click(); await closed(); };
  const toProject = async (tab) => {
    await nav(page, "Projekte");
    await page.getByRole("link", { name: /Gala/ }).click();
    if (tab) await page.getByRole("link", { name: tab, exact: true }).click();
  };
  const removePart = async (name) => {
    await button(page, name).click();
    await button(page.getByRole("dialog"), "Löschen").click();
    await page.getByRole("dialog").getByText("Unter „Gelöschtes“ kannst du es wiederherstellen.").waitFor();
    await button(page, "Ja, löschen").click();
    await closed();
  };
  await createProject(page, { name: "Gala" });
  await page.getByLabel("Neue Aufgabe").fill("Hotel buchen");
  await page.getByLabel("Neue Aufgabe").press("Enter");
  await button(page, "Aufgabe bearbeiten: Hotel buchen").click();
  await page.getByRole("dialog").getByRole("button", { name: "Löschen" }).click();
  await page.getByRole("dialog").getByText("Unter „Gelöschtes“ kannst du sie wiederherstellen.").waitFor();
  await page.getByRole("dialog").getByRole("button", { name: "Löschen" }).click();
  await closed();

  await toProject("Strom");
  await button(page, "Neue Zuleitung").click();
  await page.getByLabel("Name", { exact: true }).fill("Bühne");
  await save();
  await button(page, "Geräte anlegen").click();
  await page.getByLabel("Gerätetyp", { exact: true }).fill("Spot");
  await page.getByLabel("Leistung je Gerät in W").fill("100");
  await page.getByLabel("Anzahl").fill("3");
  await save();
  await removePart("Zuleitung bearbeiten: Bühne");
  await removePart("Bearbeiten: Spot");

  // Die drei Geräte stehen nicht einzeln da, sie kommen mit ihrem Typ.
  await nav(page, "Gelöschtes");
  await row(page, "Hotel buchen").getByText("Aufgabe in Gala").waitFor();
  await row(page, "Bühne").getByText("Zuleitung in Gala").waitFor();
  await row(page, "Spot").getByText("Gerätetyp in Gala, kommt mit seinen Geräten zurück").waitFor();
  assert.equal(await page.locator(".row.deleted").count(), 3);
  for (const name of ["Hotel buchen", "Bühne", "Spot"]) await restore(page, name);
  await page.getByText("Hier ist nichts").waitFor();

  await toProject();
  await button(page, "Aufgabe bearbeiten: Hotel buchen").waitFor();
  await page.getByRole("link", { name: "Strom", exact: true }).click();
  await button(page, "Zuleitung bearbeiten: Bühne").waitFor();
  await page.getByText("3 Geräte ohne Stromkreis").waitFor();
});
