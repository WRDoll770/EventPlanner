// Klicktests für getrennte Rechte zum Lesen, Schreiben und Herunterladen mit dem
// echten Server.
import assert from "node:assert/strict";

import { assertFitsPhone, button, createAccount, createProject, grant, heading, nav, scenario, serveApp, setUp, signIn } from "./browser.mjs";

const allSent = (page) => page.getByText("Alles ist auf dem Server").waitFor();
const log = (page) => page.getByRole("log", { name: "Nachrichten" });

async function say(page, text) {
  await page.getByLabel("Nachricht", { exact: true }).fill(text);
  await button(page, "Senden").click();
}

/** Kim ist Admin. Alex hat nur diese Rechte und ist angemeldet. */
async function two({ open, server, anotherBrowser }, permissions) {
  const kim = await open();
  await setUp(kim, server);
  await createProject(kim, { name: "Stadtfest" });
  await createAccount(kim, "Alex", permissions);
  await allSent(kim);
  const alex = await (await anotherBrowser()).open();
  await signIn(alex, "Alex");
  await allSent(alex);
  return { kim, alex };
}

scenario("Wer nur lesen darf, sieht alles und kann nichts anlegen", async (tools) => {
  const { kim, alex } = await two(tools, ["read_projects", "read_material", "read_wiki"]);
  await alex.getByText("Zum Ändern fehlt dir das Recht „Projekte schreiben“.").waitFor();
  assert.equal(await button(alex, "Neues Projekt").count(), 0);
  await alex.getByRole("link", { name: /Stadtfest/ }).click();
  await heading(alex, "Stadtfest").waitFor();
  for (const name of ["Material einplanen", "Bearbeiten", "Löschen"]) {
    assert.equal(await button(alex, name).count(), 0, name);
  }
  for (const [area, name] of [["Material", "Neues Material"], ["Wiki", "Neue Seite"]]) {
    await nav(alex, area);
    await alex.getByText(`Zum Ändern fehlt dir das Recht „${area} schreiben“.`).waitFor();
    assert.equal(await button(alex, name).count(), 0);
  }

  // Beim nächsten Öffnen gilt das neue Recht auch auf der Seite.
  await grant(kim, "Alex", "edit_wiki");
  await alex.reload();
  await button(alex, "Neue Seite").waitFor();
  assert.equal(await alex.getByText("Zum Ändern fehlt").count(), 0);
}, { serve: serveApp });

scenario("Wer nur schreiben darf, sieht nichts, auch nicht das Eigene", async (tools) => {
  const { kim, alex } = await two(tools, ["edit_projects"]);
  await alex.getByText("Du darfst hier nur schreiben.").waitFor();
  assert.equal(await alex.getByRole("link", { name: /Stadtfest/ }).count(), 0);
  assert.equal(await alex.getByText("Noch kein Projekt").count(), 0);
  await button(alex, "Neues Projekt").click();
  await alex.getByLabel("Name", { exact: true }).fill("Hafenkonzert");
  await alex.getByLabel("Von, mit Aufbau").fill("2027-01-14");
  await alex.getByLabel("Bis, mit Abbau").fill("2027-01-18");
  await button(alex, "Anlegen").click();
  await alex.getByText("Das Projekt ist angelegt. Ansehen").waitFor();
  await nav(kim, "Projekte");
  await kim.getByRole("link", { name: /Hafenkonzert/ }).waitFor();
  await allSent(alex);
  await heading(alex, "Projekte").waitFor();
  await alex.getByRole("link", { name: /Hafenkonzert/ }).waitFor({ state: "detached" });

  // Mit dem Recht zu lesen kommt alles sofort.
  await grant(kim, "Alex", "read_projects");
  await alex.getByRole("link", { name: /Hafenkonzert/ }).waitFor();
  await alex.getByRole("link", { name: /Stadtfest/ }).waitFor();
}, { serve: serveApp });

scenario("Den Projekt-Chat nur lesen oder nur schreiben", async (tools) => {
  const { kim, alex } = await two(tools, ["read_projects", "write_chat"]);
  for (const page of [kim, alex]) {
    await nav(page, /^Chat/);
    await page.getByRole("link", { name: /Stadtfest/ }).click();
    await heading(page, "Stadtfest").waitFor();
  }
  await alex.getByText("Was hier geschrieben wird, siehst du nicht.").waitFor();
  await say(alex, "blind geschrieben");
  await log(kim).getByText("blind geschrieben").waitFor();
  await say(kim, "Antwort von Kim");
  await allSent(alex);
  await log(alex).getByText("blind geschrieben").waitFor({ state: "detached" });
  assert.equal(await log(alex).getByText("Antwort von Kim").count(), 0);

  await grant(kim, "Alex", "write_chat", false);
  await grant(kim, "Alex", "read_chat");
  await log(alex).getByText("Antwort von Kim").waitFor();
  await alex.reload();
  await log(alex).getByText("blind geschrieben").waitFor();
  await alex.getByText("Zum Ändern fehlt dir das Recht „Projekt-Chat schreiben“.").waitFor();
  assert.equal(await alex.getByLabel("Nachricht", { exact: true }).count(), 0);
}, { serve: serveApp });

scenario("Ein Bild ansehen heißt nicht, es herunterzuladen", async (tools) => {
  const { kim, alex } = await two(tools, ["read_projects", "read_chat"]);
  const photo = await kim.evaluate(() => {
    const canvas = Object.assign(document.createElement("canvas"), { width: 60, height: 40 });
    canvas.getContext("2d").fillRect(0, 0, 60, 40);
    return canvas.toDataURL("image/png").split(",")[1];
  });
  for (const page of [kim, alex]) {
    await nav(page, /^Chat/);
    await page.getByRole("link", { name: /Stadtfest/ }).click();
  }
  await kim.locator('input[type="file"]').last().setInputFiles([
    { name: "Bühne.png", mimeType: "image/png", buffer: Buffer.from(photo, "base64") },
    { name: "Plan.pdf", mimeType: "application/pdf", buffer: Buffer.from("Plan") },
  ]);
  await button(kim, "Senden").click();

  await button(alex, "Bild Bühne.png groß zeigen").click();
  const dialog = alex.getByRole("dialog");
  await dialog.getByText("fehlt dir das Recht „Dateien herunterladen“").waitFor();
  await button(alex, "Schließen").click();
  assert.equal(await alex.getByRole("link", { name: /^Herunterladen/ }).count(), 0);
  await grant(kim, "Alex", "download_files");
  await alex.reload();
  await alex.getByRole("link", { name: "Herunterladen: Plan.pdf" }).waitFor();
}, { serve: serveApp });

scenario("Die Hinweise zu fehlenden Rechten passen aufs Handy", async (tools) => {
  const { alex } = await two(tools, []);
  for (const area of ["Projekte", "Material", "Wiki", /^Chat/]) {
    await nav(alex, area);
    await alex.getByText("Dir fehlen hier die Rechte").first().waitFor();
    await assertFitsPhone(alex);
  }
}, { serve: serveApp, viewport: { width: 360, height: 740 } });
