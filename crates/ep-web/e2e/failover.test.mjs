// Klicktest mit zwei echten Hauptservern: Server 1 fällt aus, die Seite wechselt.
import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { lookup } from "node:dns/promises";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { connect } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { createServer } from "node:tls";
import { promisify } from "node:util";

import { button, createAccount, createProject, grant, heading, nav, openProject, scenario, serveApp, setUp, signIn } from "./browser.mjs";

/** Zwei Adressen derselben Domain, beide auf diesem Rechner. Cookies gelten je Adresse. */
const HOSTS = ["s1.planer.localhost", "s2.planer.localhost"];

/** Nach 10 Sekunden springt Server 2 ein, nach 60 geht es zurück. */
const SOON = { timeout: 45_000 };
const LATER = { timeout: 120_000 };

/** Zwei Server, davor je ein kleiner Proxy, der wie im echten Betrieb verschlüsselt. */
async function servePair() {
  for (const host of HOSTS) {
    const found = await lookup(host, { all: true }).catch(() => []);
    assert.ok(found.some(({ address }) => address === "127.0.0.1"), `${host} muss auf diesen Rechner führen, zum Beispiel über /etc/hosts`);
  }
  const folder = await mkdtemp(join(tmpdir(), "ep-web-e2e-tls-"));
  const [key, cert] = [join(folder, "key.pem"), join(folder, "cert.pem")];
  const names = `subjectAltName=${HOSTS.map((host) => `DNS:${host}`).join(",")}`;
  await promisify(execFile)("openssl", [
    "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes", "-days", "2",
    "-subj", "/CN=Event Planner Test", "-addext", names, "-addext", "basicConstraints=critical,CA:FALSE",
    "-keyout", key, "-out", cert,
  ]);
  const secrets = { key: await readFile(key), cert: await readFile(cert) };
  const start = async (host) => {
    const server = await serveApp({ settings: { SSL_CERT_FILE: cert } });
    const sockets = new Set();
    const proxy = createServer(secrets, (outside) => {
      const inside = connect(Number(new URL(server.url).port), "127.0.0.1");
      for (const [one, other] of [[outside, inside], [inside, outside]]) {
        sockets.add(one);
        one.on("error", () => {});
        one.on("close", () => { sockets.delete(one); other.destroy(); });
        one.pipe(other);
      }
    });
    await new Promise((resolve) => proxy.listen(0, "127.0.0.1", resolve));
    const stop = async () => {
      for (const socket of sockets) socket.destroy();
      await new Promise((resolve) => proxy.close(resolve));
      await server.stop();
    };
    return { ...server, address: `https://${host}:${proxy.address().port}`, stop };
  };
  const [first, second] = await Promise.all(HOSTS.map(start));
  const stop = async () => {
    await Promise.all([first.stop(), second.stop()]);
    await rm(folder, { recursive: true });
  };
  return { url: `${first.address}/`, code: first.code, first, second, stop };
}

const file = (name) => ({ name, mimeType: "application/octet-stream", buffer: Buffer.from(`Inhalt von ${name}`) });
const message = (page, name) => page.getByRole("log", { name: "Nachrichten" }).locator("article").filter({ hasText: name });

async function openArea(page, name) {
  await nav(page, "Projekte");
  await openProject(page, "Stadtfest");
  await page.getByRole("navigation", { name: "Bereiche des Projekts" }).getByRole("link", { name }).click();
}

async function sendFile(page, name) {
  await page.locator("input[type=file]:not([accept])").setInputFiles([file(name)]);
  await button(page, "Senden").click();
  await message(page, name).waitFor();
}

/** Lädt die Datei herunter und prüft, von welchem Server sie kommt. */
async function download(page, name, server) {
  const link = page.getByRole("link", { name: `Herunterladen: ${name}` });
  const [started] = await Promise.all([page.waitForEvent("download"), link.click()]);
  assert.equal(new URL(started.url()).origin, server.address);
  assert.equal(await readFile(await started.path(), "utf8"), `Inhalt von ${name}`);
}

scenario("Server 1 fällt aus, die Seite arbeitet mit Server 2 weiter und kehrt zurück", async ({ open, server, anotherBrowser }) => {
  const { first, second } = server;
  const page = await open();
  await setUp(page, server);
  await createProject(page, { name: "Stadtfest" });
  await createAccount(page, "Alex");
  await grant(page, "Alex", "edit_projects");
  await openArea(page, "Chat");
  await sendFile(page, "Plan.txt");
  await download(page, "Plan.txt", first);
  await openArea(page, "Dateien");
  const upload = page.locator('input[type=file][aria-label="Dateien hochladen"]');
  await upload.setInputFiles([file("Rider.txt")]);
  // Vorher kennt der Server die neue Datei noch nicht. „Alles ist auf dem Server“
  // steht auch da, solange sie noch hochlädt.
  await page.getByRole("link", { name: "Herunterladen: Rider.txt" }).waitFor();
  await page.getByText("Alles ist auf dem Server").waitFor();
  await download(page, "Rider.txt", first);
  const status = await page.evaluate(async (body) => {
    const headers = { "content-type": "application/json" };
    const answer = await fetch("api/main-servers/second", { method: "POST", headers, body: JSON.stringify(body) });
    return `${answer.status} ${await answer.text()}`;
  }, { address: second.address, code: second.code, own_address: first.address });
  assert.match(status, /^201 /);

  // Eingetragen hat die Person nur eine Adresse, zu sehen sind beide.
  await page.getByRole("link", { name: "Mein Konto" }).click();
  await page.getByText(`Server 1: ${first.address} (gerade verbunden)`).waitFor(SOON);
  await page.getByText(`Server 2: ${second.address}`).waitFor();
  const notReady = page.getByText("klappt der Wechsel gerade noch nicht");
  await notReady.waitFor({ state: "detached", ...SOON });

  await first.halt();
  await page.getByText("Offline", { exact: true }).waitFor();
  await nav(page, "Projekte");
  await createProject(page, { name: "Hafenkonzert" });
  await page.getByText("1 Eintrag wartet auf den Server").waitFor();
  await page.getByText("Verbunden mit Server 2").waitFor(SOON);
  const provisional = page.getByText("1 Eintrag ist auf Server 2 gesichert, aber noch nicht endgültig");
  await provisional.waitFor();
  assert.equal(await page.getByText("Nicht angemeldet").count(), 0);

  // Auch wer die Seite jetzt neu öffnet, findet alles wieder, obwohl ihr Server aus ist.
  await page.reload();
  await provisional.waitFor(SOON);
  await page.getByRole("link", { name: "Mein Konto" }).click();
  await page.getByText(`Server 2: ${second.address} (gerade verbunden)`).waitFor();

  // Dateien aus dem Chat kommen von Server 2. Neue nimmt er nicht an, sie warten.
  await openArea(page, "Chat");
  await download(page, "Plan.txt", second);
  await sendFile(page, "Nachtrag.txt");
  await message(page, "Nachtrag.txt").getByText("Wird gesendet, sobald Server 1 wieder da ist.").waitFor();
  await page.getByText("1 Eintrag wartet auf den Server").waitFor();

  await openArea(page, "Dateien");
  await download(page, "Rider.txt", second);
  await page.getByText("Hochladen geht erst wieder, wenn Server 1 zurück ist.").waitFor();
  assert.ok(await button(page, "Dateien hochladen").isDisabled());

  // Wer Server 2 direkt öffnet, sieht denselben Stand und kann mitarbeiten.
  const other = await (await anotherBrowser()).context.newPage();
  await other.goto(second.address);
  await signIn(other, "Kim");
  await heading(other, "Projekte").waitFor();
  await other.getByRole("link", { name: /Hafenkonzert/ }).waitFor();
  await createProject(other, { name: "Wintermarkt" });
  await nav(page, "Projekte");
  await page.getByRole("link", { name: /Wintermarkt/ }).waitFor();

  // Alex schreibt auch noch etwas und schließt dann die Seite.
  const { context } = await anotherBrowser();
  const alex = await context.newPage();
  await alex.goto(second.address);
  await signIn(alex, "Alex");
  await createProject(alex, { name: "Zirkus" });
  await page.getByRole("link", { name: /Zirkus/ }).waitFor();
  await alex.close();
  // Auf Server 1 fehlt Alex „Projekte bearbeiten“, Server 2 weiß davon noch nichts.
  const database = new DatabaseSync(first.database);
  assert.equal(database.prepare("DELETE FROM permissions WHERE permission = 1").run().changes, 1);
  database.close();

  await first.restart();
  for (const one of [page, other]) {
    await one.getByText("Verbunden mit Server 2").waitFor({ state: "detached", ...LATER });
    await one.getByRole("link", { name: "Mein Konto" }).click();
    await one.getByText(`Server 1: ${first.address} (gerade verbunden)`).waitFor(LATER);
    await nav(one, "Projekte");
    for (const name of [/Stadtfest/, /Hafenkonzert/, /Wintermarkt/]) {
      await one.getByRole("link", { name }).waitFor();
      assert.equal(await one.getByRole("link", { name }).count(), 1);
    }
  }
  // Server 1 lehnt das Projekt von Alex ab. Es verschwindet überall, nur Alex sieht den Grund.
  const reopened = await context.newPage();
  await reopened.goto(second.address);
  await reopened.getByText("Der Server hat Änderungen abgelehnt").waitFor(LATER);
  for (const one of [page, other]) {
    await one.getByRole("link", { name: /Zirkus/ }).waitFor({ state: "detached" });
    await one.getByText("Alles ist auf dem Server").waitFor(SOON);
  }

  for (const one of [page, other]) {
    await openArea(one, "Chat");
    await download(one, "Nachtrag.txt", first);
  }
  // Auch andere Anfragen gehen jetzt wieder an Server 1, hier von der Seite von Server 2.
  await nav(other, "Personen");
  await other.getByText("Kim").first().waitFor();
}, { serve: servePair });
