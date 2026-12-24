import assert from "node:assert/strict";
import { assertFitsPhone, button, createProject, scenario } from "./browser.mjs";
import { hall } from "./glb.mjs";
import { cable, mvr, spots, uuid } from "./mvr.mjs";

const closed = (page) => page.getByRole("dialog").waitFor({ state: "detached" });
const openDmx = (page) => page.getByRole("link", { name: "DMX", exact: true }).click();
const issue = (page, text) => page.locator(".issue").filter({ hasText: text });
/** Gerät oder Node im Plan von oben. Der Titel beginnt mit dem Namen. */
const mark = (page, name) => page.locator(".mark").filter({ has: page.locator("title", { hasText: name }) });

async function save(page) {
  await button(page.getByRole("dialog"), "Speichern").click();
  await closed(page);
}

async function loadMvr(page, file, message) {
  await button(page, "MVR laden").click();
  await page.getByLabel("MVR-Datei").setInputFiles(file);
  await button(page, "Übernehmen").click();
  await closed(page);
  await page.getByText(message).waitFor();
}

async function createNode(page, name, { x, y, outputs } = {}) {
  await button(page, "Neuer Node").click();
  await page.getByLabel("Name", { exact: true }).fill(name);
  if (x) await page.getByLabel("Quer in m").fill(x);
  if (y) await page.getByLabel("Tiefe in m").fill(y);
  if (outputs) await page.getByLabel("Anzahl Ausgänge").fill(outputs);
  await save(page);
}

async function suggest(page) {
  await button(page, "Vorschlag berechnen").click();
  await page.getByText("Vorschlag gespeichert.").waitFor();
}

async function center(page, name) {
  const shape = mark(page, name).locator("circle, rect");
  await shape.scrollIntoViewIfNeeded();
  const { x, y, width, height } = await shape.boundingBox();
  return [x + width / 2, y + height / 2];
}

/** Zieht von einem Gerät zu einem anderen oder um `by` Bildpunkte. */
async function drag(page, from, to) {
  const start = await center(page, from);
  const end = Array.isArray(to) ? [start[0] + to[0], start[1] + to[1]] : await center(page, to);
  await page.mouse.move(...start);
  await page.mouse.down();
  await page.mouse.move(...end, { steps: 8 });
  await page.mouse.up();
}

/** Alle Geräte einer Linie in Reihenfolge, wie sie in der Liste stehen. */
async function order(page, universe) {
  const list = page.getByRole("list", { name: `Universum ${universe}`, includeHidden: true });
  const rows = await list.locator(".row-text").evaluateAll((rows) =>
    rows.map((row) => [row.children[0].textContent, row.children[1].textContent]));
  const wired = rows.map(([name, text]) => [name, text.match(/(\S+ Ausgang \d+), Stelle (\d+)/)]);
  return wired.filter(([, place]) => place)
    .sort((a, b) => a[1][1].localeCompare(b[1][1]) || a[1][2] - b[1][2])
    .map(([name, place]) => `${place[1]}: ${name}`);
}

async function editFixture(page, name, fields) {
  await page.getByText("Einzelne Geräte").evaluateAll((all) => all.forEach((one) => { one.parentElement.open = true; }));
  await button(page, `Bearbeiten: ${name}`).click();
  for (const [label, text] of Object.entries(fields)) await page.getByLabel(label).fill(text);
}

scenario("MVR laden, Node platzieren, Vorschlag, Kabel umhängen, neu laden", async ({ open }) => {
  const page = await open();
  await createProject(page, { name: "Winterklang" });
  await openDmx(page);
  await page.getByText("Noch nichts zu sehen").waitFor();
  const fixtures = spots(4);
  fixtures[2].address = "2.101";
  await loadMvr(page, mvr(fixtures, { channels: 16 }), "4 Geräte übernommen.");
  await issue(page, "3 Geräte ohne vollständige DMX-Adresse").waitFor();

  // Ein neuer Node steht frei, danach zieht man ihn an seinen Platz.
  await createNode(page, "Traverse");
  await button(page, "Verkleinern").click();
  await drag(page, "Node Traverse", [0, 60]);
  await button(page, "Node bearbeiten: Traverse").click();
  const depth = await page.getByLabel("Tiefe in m").inputValue();
  assert.match(depth, /^-\d/);
  assert.equal(await page.getByLabel("Quer in m").inputValue(), "-2");
  await button(page, "Abbrechen").click();
  await closed(page);

  await suggest(page);
  assert.equal(await page.locator(".issue").count(), 0);
  assert.deepEqual(await order(page, 1), [
    "Traverse Ausgang 1: Spot 1 (101)",
    "Traverse Ausgang 1: Spot 2 (102)",
    "Traverse Ausgang 1: Spot 4 (104)",
  ]);
  assert.deepEqual(await order(page, 2), ["Traverse Ausgang 2: Spot 3 (103)"]);

  await page.getByLabel("Kabel ziehen").check();
  await drag(page, "Spot 4", "Spot 1");
  await page.getByText("Kabel gespeichert.").waitFor();
  const changed = [
    "Traverse Ausgang 1: Spot 2 (102)",
    "Traverse Ausgang 1: Spot 4 (104)",
    "Traverse Ausgang 1: Spot 1 (101)",
  ];
  assert.deepEqual(await order(page, 1), changed);

  await page.reload();
  await mark(page, "Spot 4").waitFor();
  assert.deepEqual(await order(page, 1), changed);
  await button(page, "Node bearbeiten: Traverse").click();
  assert.equal(await page.getByLabel("Tiefe in m").inputValue(), depth);
  await button(page, "Abbrechen").click();
  await closed(page);
  await page.getByText("Universum 1, 3 Geräte").waitFor();

  // Was von Hand verkabelt ist, lässt der nächste Vorschlag stehen.
  await button(page, "Vorschlag berechnen").click();
  await page.getByText("Der Vorschlag ist derselbe wie bisher.").waitFor();
  assert.deepEqual(await order(page, 1), changed);
});

scenario("doppelte Adressen und zu lange Linien fallen sofort auf", async ({ open }) => {
  const page = await open();
  await createProject(page, { name: "Gala" });
  await openDmx(page);
  await loadMvr(page, mvr(spots(3), { channels: 16 }), "3 Geräte übernommen.");
  await createNode(page, "Links");
  await suggest(page);
  assert.equal(await page.locator(".map .fault").count(), 0);

  await editFixture(page, "Spot 2 (102)", { "Adresse, 16 Kanäle": "1.500" });
  await button(page, "Speichern").click();
  await page.getByText("höchstens auf Adresse 1.497").waitFor();
  await page.getByLabel("Adresse, 16 Kanäle").fill("1.10");
  await save(page);
  await issue(page, "Adresskonflikt 1.10 bis 16: Spot 1 (101) und Spot 2 (102)").waitFor();
  assert.equal(await page.locator(".map .mark .fault").count(), 2);
  assert.ok(await page.locator(".usage .fault").count() >= 2);

  await button(page, "Grenzen ändern").click();
  await page.getByLabel("Höchstens Meter je Linie").fill("5");
  await save(page);
  await issue(page, "m Kabel, eingestellt sind höchstens 5 m").waitFor();
  await page.locator(".cable.fault").waitFor({ state: "attached" });
});

scenario("alles geht auch ohne Ziehen", async ({ open }) => {
  const page = await open();
  await createProject(page, { name: "Messe" });
  await openDmx(page);
  await button(page, "Geräte anlegen").click();
  await page.getByLabel("Gerätetyp", { exact: true }).fill("Bar");
  await page.getByLabel("Anzahl").fill("3");
  await page.getByLabel("DMX-Kanäle je Gerät").fill("600");
  await button(page, "Speichern").click();
  await page.getByText("Bitte gib eine Zahl von 1 bis 512 ein").waitFor();
  await page.getByLabel("DMX-Kanäle je Gerät").fill("10");
  await save(page);
  await createNode(page, "Links", { x: "-3", y: "2,5", outputs: "1" });
  await createNode(page, "Rechts", { x: "8" });

  await editFixture(page, "Bar 1", { "Adresse, 10 Kanäle": "3.1", "Quer in m": "-1,5", "Höhe in m": "4" });
  await save(page);
  await editFixture(page, "Bar 2", { "Adresse, 10 Kanäle": "3.11" });
  await save(page);

  await button(page, "Kabel: Bar 1").click();
  await page.getByLabel("Kabel in Universum 3").selectOption({ label: "Links Ausgang 1, frei" });
  await save(page);
  await button(page, "Kabel: Bar 2").click();
  await page.getByLabel("Kabel in Universum 3").selectOption({ label: "Hinter Bar 1, Links Ausgang 1" });
  await save(page);
  assert.deepEqual(await order(page, 3), ["Links Ausgang 1: Bar 1", "Links Ausgang 1: Bar 2"]);

  // Die ganze Linie an einen anderen Node, danach ein Gerät lösen.
  await button(page, "Linie bearbeiten: Links Ausgang 1").click();
  await page.getByLabel("Ausgang", { exact: true }).selectOption({ label: "Rechts Ausgang 2, frei" });
  await save(page);
  await button(page, "Kabel: Bar 1").click();
  await page.getByLabel("Kabel in Universum 3").selectOption({ label: "Nicht verkabelt" });
  await save(page);
  await page.reload();
  await mark(page, "Bar 1").waitFor();
  assert.deepEqual(await order(page, 3), ["Rechts Ausgang 2: Bar 2"]);
  await editFixture(page, "Bar 1", {});
  assert.equal(await page.getByLabel("Quer in m").inputValue(), "-1,5");
  assert.equal(await page.getByLabel("Höhe in m").inputValue(), "4");
  await button(page, "Abbrechen").click();
  await closed(page);

  await button(page, "Node bearbeiten: Rechts").click();
  await button(page.getByRole("dialog"), "Löschen").click();
  await button(page, "Ja, löschen").click();
  await closed(page);
  await issue(page, "Eine DMX-Linie hat keinen Node mehr").waitFor();
  await button(page, "Linie bearbeiten: Linie ohne Node").click();
  await page.getByLabel("Ausgang", { exact: true }).selectOption({ label: "Links Ausgang 1, frei" });
  await save(page);
  assert.deepEqual(await order(page, 3), ["Links Ausgang 1: Bar 2"]);
});

scenario("Kabel aus der MVR-Datei kommen genau einmal an", async ({ open }) => {
  const page = await open();
  await createProject(page, { name: "Tour" });
  await openDmx(page);
  const fixtures = spots(4);
  fixtures.forEach((one, index) => { one.address = `1.${1 + index * 16}`; });
  fixtures[2].cables = cable(uuid(1));
  fixtures[3].address = "2.1";
  const file = mvr(fixtures, { channels: 16, node: cable(uuid(3), "B") });
  await loadMvr(page, file, "4 Geräte übernommen. Dazu 1 DMX-Linie.");
  const wired = ["Bühne Ausgang 2: Spot 3 (103)", "Bühne Ausgang 2: Spot 1 (101)"];
  assert.deepEqual(await order(page, 1), wired);
  await loadMvr(page, file, "1 DMX-Linie ausgelassen, weil Geräte darin schon verkabelt sind.");
  assert.deepEqual(await order(page, 1), wired);
  assert.equal(await page.locator(".map .node").count(), 1);
});

scenario("unmögliche Kabel sagen warum, und zwei Tabs überschreiben sich nicht", async ({ open }) => {
  const page = await open();
  await createProject(page, { name: "Gala" });
  await openDmx(page);
  const fixtures = spots(3);
  fixtures.forEach((one, index) => { one.address = `${index + 1}.1`; });
  await loadMvr(page, mvr(fixtures, { channels: 16 }), "3 Geräte übernommen.");
  await createNode(page, "Links", { outputs: "2" });
  await page.getByLabel("Kabel ziehen").check();
  await drag(page, "Spot 1", "Spot 2");
  await page.getByText("Spot 1 hängt noch an keinem Node.").waitFor();
  await drag(page, "Node Links", "Spot 1");
  await page.getByText("Kabel gespeichert.").waitFor();
  await drag(page, "Spot 1", "Spot 2");
  await page.getByText("Spot 2 hat keine Adresse in Universum 1.").waitFor();

  const other = await open(new URL(page.url()).hash);
  // Antippen öffnet beim Kabelziehen die Auswahl als Liste.
  await page.mouse.click(...(await center(page, "Spot 1")));
  await page.getByLabel("Kabel in Universum 1").selectOption({ label: "Links Ausgang 2, frei" });
  await other.getByText("Einzelne Geräte").first().click();
  await button(other, "Kabel: Spot 1 (101)").click();
  await other.getByLabel("Kabel in Universum 1").selectOption({ label: "Nicht verkabelt" });
  await save(other);
  await button(page, "Speichern").click();
  await page.getByText("Das Kabel wurde inzwischen geändert.").waitFor();
});

scenario("DMX-Plan auf dem Handy und ohne Netz", async ({ open, server, context }) => {
  const page = await open();
  await page.evaluate(() => navigator.serviceWorker.ready);
  await createProject(page, { name: "Winterklang" });
  await openDmx(page);
  await page.getByText("Eine Elektrofachkraft muss den Plan prüfen.").waitFor();
  await assertFitsPhone(page);
  await server.stop();
  await context.setOffline(true);
  await page.reload();
  await loadMvr(page, mvr(spots(6), { channels: 16 }), "6 Geräte übernommen.");
  await button(page, "Neuer Node").click();
  await page.getByText("Universen fest einstellen").click();
  await assertFitsPhone(page);
  await button(page, "Abbrechen").click();
  await createNode(page, "Links");
  await suggest(page);
  await page.getByText("Einzelne Geräte").first().click();
  await assertFitsPhone(page);
  // Mit dem Finger ziehen verschiebt das Gerät und nicht die Seite.
  const [x, y] = await center(page, "Spot 6");
  const scroll = await page.evaluate(() => scrollY);
  const client = await context.newCDPSession(page);
  const touch = (type, points) => client.send("Input.dispatchTouchEvent", { type, touchPoints: points });
  await touch("touchStart", [{ x, y }]);
  for (let step = 1; step <= 5; step++) await touch("touchMove", [{ x, y: y + step * 10 }]);
  await touch("touchEnd", []);
  await page.waitForFunction(() => !document.querySelector(".mark.target"));
  assert.equal(await page.evaluate(() => scrollY), scroll);
  await button(page, "Bearbeiten: Spot 6 (106)").click();
  await page.waitForFunction(() => document.getElementById("position-y").value.startsWith("-"));
  await assertFitsPhone(page);
  await button(page, "Abbrechen").click();
  await page.reload();
  await page.getByText("Universum 1, 6 Geräte").waitFor();
}, { viewport: { width: 360, height: 640 }, hasTouch: true });

scenario("viele Adresskonflikte verdrängen auf dem Handy nichts aus der Checkliste", async ({ open }) => {
  const page = await open();
  await createProject(page, { name: "Winterklang" });
  await openDmx(page);
  // Alle heißen gleich, und zwei haben dieselbe Adresse. So ergeben mehrere Paare denselben Text.
  const addresses = [1, 1, 2, 3, 4];
  const fixtures = spots(5).map((one, index) => ({ ...one, name: "Spot", id: "", address: `1.${addresses[index]}` }));
  await loadMvr(page, mvr(fixtures, { channels: 16 }), "5 Geräte übernommen.");
  await page.getByRole("link", { name: "Überblick", exact: true }).click();
  const checklist = page.getByRole("region", { name: "Checkliste" });
  await checklist.getByText("Location fehlt").waitFor();
  // Ohne Zuleitung und Node fehlen Angaben dafür mit Absicht.
  assert.equal(await checklist.getByText(/ohne gültige Wattzahl|noch an keiner DMX-Linie/).count(), 0);
  const conflicts = checklist.getByRole("listitem").filter({ hasText: "Adresskonflikt" });
  assert.equal(await conflicts.count(), 5);
  await assertFitsPhone(page);
  await checklist.getByText(/weitere Meldungen der Planer/).click();
  assert.equal(await conflicts.count(), 9);
  await assertFitsPhone(page);
  await conflicts.first().getByRole("link", { name: /^Zum DMX-Planer: Adresskonflikt/ }).click();
  await issue(page, "Adresskonflikt").first().waitFor();
  await createNode(page, "Traverse");
  await page.getByRole("link", { name: "Überblick", exact: true }).click();
  await checklist.getByText(/noch an keiner DMX-Linie/).waitFor({ state: "attached" });
}, { viewport: { width: 360, height: 640 } });

const space = (page) => page.locator(".space > canvas").first();
async function show3d(page) {
  await page.getByLabel("3D", { exact: true }).check();
  await page.getByText("Daneben ziehen dreht die Ansicht.").waitFor();
  await space(page).scrollIntoViewIfNeeded();
  await page.getByText("Wird geladen …").waitFor({ state: "detached" });
}

/** Tastet die Fläche mit der Maus ab, bis der Hinweis zum Namen passt. */
async function find(page, name) {
  await space(page).scrollIntoViewIfNeeded();
  const found = await space(page).evaluate((canvas, name) => {
    const { left, top, right, bottom } = canvas.getBoundingClientRect();
    for (let clientY = top + 4; clientY < bottom; clientY += 9) {
      for (let clientX = left + 4; clientX < right; clientX += 9) {
        canvas.dispatchEvent(new PointerEvent("pointermove", { clientX, clientY, pointerType: "mouse" }));
        if (canvas.title.startsWith(name)) return [clientX, clientY];
      }
    }
    return null;
  }, name);
  assert.ok(found, `${name} ist in 3D nicht zu finden.`);
  return found;
}

async function drag3d(page, start, end) {
  await page.mouse.move(...start);
  await page.mouse.down();
  await page.mouse.move(...end, { steps: 8 });
  await page.mouse.up();
}

/** Quer, Tiefe und Höhe eines Nodes in Metern. */
async function nodePosition(page, name) {
  await button(page, `Node bearbeiten: ${name}`).click();
  const fields = ["Quer in m", "Tiefe in m", "Höhe in m"].map((label) => page.getByRole("dialog").getByLabel(label).inputValue());
  await button(page, "Abbrechen").click();
  await closed(page);
  return (await Promise.all(fields)).map((text) => Number(text.replace(",", ".")));
}
/** Wartet, bis sich ein Wert gegenüber `before` geändert hat. */
async function changed(read, before) {
  for (let tries = 0; tries < 30; tries++) {
    const now = await read();
    if (String(now) !== String(before)) return now;
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  throw new Error(`Es bleibt bei ${before}.`);
}
const cableMeters = async (page) =>
  Number((await page.locator(".universe, .row-text").allTextContents()).join(" ").match(/([\d,]+) m Kabel/)[1].replace(",", "."));

scenario("Node in 3D verschieben, Höhe ändern und Kabel ziehen, 2D zeigt dasselbe", async ({ open }) => {
  const page = await open();
  await createProject(page, { name: "Winterklang" });
  await openDmx(page);
  const fixtures = spots(3).map((one, index) => ({ ...one, x: index * 3, address: `1.${1 + index * 16}` }));
  await loadMvr(page, mvr(fixtures, { channels: 16 }), "3 Geräte übernommen.");
  await createNode(page, "Links", { x: "-3", y: "0" });
  await show3d(page);

  await page.getByLabel("Kabel ziehen").check();
  await drag3d(page, await find(page, "Node Links"), await find(page, "Spot 1"));
  await page.getByText("Kabel gespeichert.").waitFor();
  await drag3d(page, await find(page, "Spot 1"), await find(page, "Spot 3"));
  const wired = ["Links Ausgang 1: Spot 1 (101)", "Links Ausgang 1: Spot 3 (103)"];
  assert.deepEqual(await changed(() => order(page, 1), wired.slice(0, 1)), wired);

  await page.getByLabel("Verschieben").check();
  const before = await nodePosition(page, "Links");
  const length = await cableMeters(page);
  let [x, y] = await find(page, "Node Links");
  await drag3d(page, [x, y], [x - 60, y + 50]);
  const moved = await changed(() => nodePosition(page, "Links"), before);
  assert.ok(moved[0] < before[0] - 0.2, `nicht nach links: ${moved}`);
  assert.ok(moved[1] < before[1] - 0.2, `nicht nach vorn: ${moved}`);
  assert.equal(moved[2], before[2]);

  await page.getByLabel("Höhe ändern").check();
  [x, y] = await find(page, "Node Links");
  await drag3d(page, [x, y], [x + 30, y - 60]);
  const raised = await changed(() => nodePosition(page, "Links"), moved);
  assert.ok(raised[2] > moved[2] + 0.2, `nicht höher: ${raised}`);
  assert.deepEqual(raised.slice(0, 2), moved.slice(0, 2));

  // Das Kabel ist genau um den neuen Weg entlang der Achsen länger.
  // Spot 1 hängt in 6 m Höhe, siehe `mvr`.
  const way = (at) => Math.abs(at[0]) + Math.abs(at[1]) + Math.abs(at[2] - 6);
  const longer = (await cableMeters(page)) - length;
  assert.ok(Math.abs(longer - (way(raised) - way(before))) < 0.11, `${longer} statt ${way(raised) - way(before)}`);

  // Antippen öffnet das Fenster, auch in 3D.
  await page.mouse.click(...(await find(page, "Node Links")));
  await page.getByRole("dialog", { name: "Node bearbeiten" }).waitFor();
  await button(page, "Abbrechen").click();
  await closed(page);

  await page.getByLabel("Von oben").check();
  assert.equal(await page.getByLabel("Verschieben").isChecked(), true);
  await mark(page, "Node Links").waitFor();
  const transform = await mark(page, "Node Links").getAttribute("transform");
  assert.deepEqual(transform.match(/-?[\d.]+/g).map(Number), [raised[0], -raised[1]]);
  await page.reload();
  assert.deepEqual(await nodePosition(page, "Links"), raised);
});

scenario("ohne 3D im Browser bleibt der Plan von oben nutzbar", async ({ open, context }) => {
  await context.addInitScript(() => {
    const original = HTMLCanvasElement.prototype.getContext;
    HTMLCanvasElement.prototype.getContext = function (kind, ...rest) {
      return kind.startsWith("webgl") ? null : original.call(this, kind, ...rest);
    };
  });
  const page = await open();
  await createProject(page, { name: "Gala" });
  await openDmx(page);
  await createNode(page, "Links");
  await page.getByLabel("3D", { exact: true }).click();
  await page.getByText("Dieser Browser kann den Plan gerade nicht in 3D zeigen.").waitFor();
  assert.equal(await page.getByLabel("Von oben").isChecked(), true);
  const before = await nodePosition(page, "Links");
  // Sonst liegt der Node vielleicht unter der festen Leiste am oberen Rand.
  await mark(page, "Node Links").evaluate((node) => node.scrollIntoView({ block: "center" }));
  await drag(page, "Node Links", [60, 0]);
  await changed(() => nodePosition(page, "Links"), before);
});

scenario("3D auf dem Handy: ein Finger zieht oder dreht, zwei Finger zoomen", async ({ open, context }) => {
  const page = await open();
  await page.evaluate(() => navigator.serviceWorker.ready);
  await createProject(page, { name: "Messe" });
  await openDmx(page);
  await createNode(page, "Links", { x: "0", y: "0" });
  await context.setOffline(true); // ohne Netz geht 3D genauso
  await show3d(page);
  await assertFitsPhone(page);
  const client = await context.newCDPSession(page);
  const touch = (type, points) =>
    client.send("Input.dispatchTouchEvent", { type, touchPoints: points.map(([x, y], id) => ({ x, y, id })) });
  const swipe = async (from, to) => {
    await touch("touchStart", [from]);
    for (let step = 1; step <= 5; step++) {
      await touch("touchMove", [from.map((value, axis) => value + ((to[axis] - value) * step) / 5)]);
    }
    await touch("touchEnd", []);
  };
  const before = await nodePosition(page, "Links");
  await space(page).scrollIntoViewIfNeeded();
  const box = await space(page).boundingBox();
  const middle = [box.x + box.width / 2, box.y + box.height / 2];

  // Neben dem Node dreht sich nur die Ansicht, und zwei Finger verschieben ihn auch dann
  // nicht, wenn einer auf ihm liegt.
  await swipe([box.x + 30, box.y + 40], [box.x + 90, box.y + 40]);
  await touch("touchStart", [middle]);
  await touch("touchStart", [middle, [middle[0] + 50, middle[1] + 50]]);
  await touch("touchMove", [middle, [middle[0] + 90, middle[1] + 90]]);
  await touch("touchEnd", []);
  assert.deepEqual(await nodePosition(page, "Links"), before);

  await space(page).scrollIntoViewIfNeeded();
  await button(page, "Alles zeigen").click();
  await space(page).scrollIntoViewIfNeeded();
  const now = await space(page).boundingBox();
  const center = [now.x + now.width / 2, now.y + now.height / 2];
  await swipe(center, [center[0] + 60, center[1]]);
  const moved = await changed(() => nodePosition(page, "Links"), before);
  assert.ok(moved[0] > before[0] + 0.2, `nicht nach rechts: ${moved}`);
}, { viewport: { width: 360, height: 640 }, hasTouch: true });

scenario("Location im 3D-Plan zeigen, ausrichten und wiederfinden", async ({ open }) => {
  const page = await open();
  await createProject(page, { name: "Sommerfest" });
  await openDmx(page);
  await createNode(page, "Links", { x: "4", y: "2" });
  await show3d(page);
  const choice = page.getByLabel("Location zeigen");
  assert.equal(await choice.count(), 0); // ohne Modell gibt es nichts zu zeigen

  await page.getByRole("link", { name: "3D", exact: true }).click();
  await page.getByLabel("Modell wählen", { exact: true })
    .setInputFiles({ name: "halle.glb", mimeType: "model/gltf-binary", buffer: hall() });
  await page.getByRole("heading", { name: "halle.glb" }).waitFor();
  await openDmx(page);
  await show3d(page);
  await choice.waitFor();
  const empty = await space(page).screenshot();
  await choice.check();
  const ready = page.getByText("Die Stelle ist die Mitte des Modells am Boden.");
  await ready.waitFor();
  const picture = () => space(page).screenshot().then((image) => image.toString("base64"));
  const shown = await changed(picture, empty.toString("base64"));
  // Von selbst steht sie mitten unter dem Plan.
  assert.equal(await page.getByLabel("Location quer in m").inputValue(), "4");
  assert.equal(await page.getByLabel("Location Tiefe in m").inputValue(), "2");

  await page.getByLabel("Location drehen in Grad").fill("30");
  await page.getByLabel("Location quer in m").fill("5.5");
  await page.getByLabel("Location quer in m").press("Tab");
  await changed(picture, shown);

  // Durch die Location hindurch lässt sich der Node wie vorher ziehen.
  const before = await nodePosition(page, "Links");
  const [x, y] = await find(page, "Node Links");
  await drag3d(page, [x, y], [x + 60, y]);
  await changed(() => nodePosition(page, "Links"), before);

  await page.reload();
  await show3d(page);
  await ready.waitFor();
  assert.equal(await choice.isChecked(), true);
  assert.equal(await page.getByLabel("Location drehen in Grad").inputValue(), "30");
  assert.equal(await page.getByLabel("Location quer in m").inputValue(), "5.5");
  await choice.uncheck();
  await ready.waitFor({ state: "detached" });
});

scenario("ein kaputtes Modell stört den 3D-Plan nicht", async ({ open }) => {
  const page = await open();
  await createProject(page, { name: "Gala" });
  await page.getByRole("link", { name: "3D", exact: true }).click();
  // Der Anfang stimmt, der Rest ist abgeschnitten.
  await page.getByLabel("Modell wählen", { exact: true })
    .setInputFiles({ name: "kaputt.glb", mimeType: "model/gltf-binary", buffer: hall().subarray(0, 200) });
  await page.getByRole("heading", { name: "kaputt.glb" }).waitFor();
  await openDmx(page);
  await createNode(page, "Links");
  await show3d(page);
  await page.getByLabel("Location zeigen").check();
  await page.getByText("Die Location ließ sich nicht anzeigen.").waitFor();
  await find(page, "Node Links");
  await assertFitsPhone(page);
}, { viewport: { width: 360, height: 640 } });

scenario("mehr als 24 Geräte je Linie gehen mit Warnung", async ({ open }) => {
  const page = await open();
  await createProject(page, { name: "Tour" });
  await openDmx(page);
  await loadMvr(page, mvr(spots(27), { channels: 16 }), "27 Geräte übernommen.");
  await createNode(page, "Links", { outputs: "1" });
  await suggest(page);
  await issue(page, "27 Geräte, geplant sind höchstens 24").waitFor();
  assert.equal((await order(page, 1)).length, 27);
  // Von Hand umhängen geht auch über der eingestellten Zahl.
  await button(page, "Grenzen ändern").click();
  await page.getByLabel("Höchstens Geräte je Linie").fill("26");
  await save(page);
  await page.getByLabel("Kabel ziehen").check();
  await drag(page, "Spot 27 (127)", "Spot 1 (101)");
  await page.getByText("Kabel gespeichert.").waitFor();
  await issue(page, "27 Geräte, geplant sind höchstens 26").waitFor();
});
