// Gemeinsame Teile der Klicktests für die fertig gebaute Website in Chromium.
// Vorher bauen: trunk build --release (im Ordner crates/ep-web) und
// cargo build --package ep-server
import assert from "node:assert/strict";
import { execFile, spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { createServer, request as httpRequest } from "node:http";
import { createServer as createHttpsServer } from "node:https";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, test } from "node:test";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";

const { chromium } = createRequire(import.meta.url)("playwright");
export const DIST = new URL("../dist/", import.meta.url);
const TYPES = { html: "text/html", js: "text/javascript", wasm: "application/wasm", css: "text/css", woff2: "font/woff2" };

/** Führt im Testbrowser auf diesen Rechner, zählt dort aber wie jede fremde Adresse als nicht sicher. */
export const OTHER_HOST = "planer.test";
// Unter diesen Namen erreicht der Browser den Server mit `serveBehindProxy`.
const INTERNET = "plan.example.com";
const LOCAL = "lan.example.com";

let browser;
let fullBrowser;
// Ein Mikrofon, das piept, und niemand fragt danach.
const microphone = ["--use-fake-device-for-media-stream", "--use-fake-ui-for-media-stream"];
const hosts = [OTHER_HOST, INTERNET, LOCAL];
const args = [
  ...microphone,
  "--enable-unsafe-swiftshader",
  // Der Test mit zwei Servern nutzt ein eigenes Zertifikat, dem sonst niemand vertraut.
  "--ignore-certificate-errors",
  `--host-resolver-rules=${hosts.map((host) => `MAP ${host} 127.0.0.1`).join()}`,
];
// Ein Proxy aus der Umgebung würde die Namen selbst im Internet suchen.
const direct = [process.env.no_proxy ?? process.env.NO_PROXY, ...hosts].filter(Boolean).join();
const env = { ...process.env, no_proxy: direct, NO_PROXY: direct };
before(async () => { browser = await chromium.launch({ args, env }); });
after(() => Promise.all([browser.close(), fullBrowser?.close()]));

/**
 * Woher die Seite etwas laden darf, so wie es der echte Server vorgibt. Die Tests schreiben
 * es nicht selbst hin, sonst prüften sie etwas anderes als das, was ausgeliefert wird.
 */
let policies;
const readPolicies = async () => {
  const server = await serveApp();
  try {
    const read = async (path) => (await fetch(server.url + path)).headers.get("content-security-policy");
    return { page: await read(""), file: await read("sw.js") };
  } finally {
    await server.stop();
  }
};
/** Mit `onlyOwn` wie am temporären Server, der keine anderen Server erlaubt. */
export const policyFor = async (path, { onlyOwn = false } = {}) => {
  policies ??= readPolicies();
  const { page, file } = await policies;
  const policy = path === "index.html" ? page : file;
  return { "content-security-policy": onlyOwn ? policy.replace(/ (https:|wss:|http:\/\/[^ ;]+|ws:\/\/[^ ;]+)(?=[ ;])/g, "") : policy };
};

/** Liefert die Website aus. `replaced` ersetzt einzelne Dateien. */
async function serveFiles() {
  const replaced = new Map();
  const server = createServer(async (request, response) => {
    const path = request.url === "/" ? "index.html" : request.url.slice(1);
    try {
      const body = replaced.get(path) ?? (await readFile(new URL(path, DIST)));
      response.writeHead(200, { "content-type": TYPES[path.split(".").pop()], ...(await policyFor(path)) }).end(body);
    } catch {
      response.writeHead(404).end();
    }
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const stop = () => {
    server.closeAllConnections();
    return new Promise((resolve) => server.close(resolve));
  };
  return { url: `http://127.0.0.1:${server.address().port}/`, replaced, stop };
}

export const SERVER = new URL("../../../target/debug/ep-server", import.meta.url);

/**
 * Startet den echten Hauptserver mit leerer Datenbank. `code` richtet ihn ein.
 * `listen` ist seine Adresse, ohne Angabe mit einem freien Port. `settings` sind weitere Umgebungsvariablen.
 * Nach `halt` startet `restart` ihn unter derselben Adresse wieder. `backup` sichert alles beim
 * Neustart, `restore` spielt das ein und startet ihn danach.
 * `log` liefert das bisherige Protokoll aller Starts.
 * `database` ist die Datei der Datenbank, zum Ändern, während der Server steht.
 * `run` ruft einen Befehl des Programms auf, während der Server steht.
 */
export async function serveApp({ listen = ANY_PORT, settings = {} } = {}) {
  const data = await mkdtemp(join(tmpdir(), "ep-web-e2e-"));
  const backups = await mkdtemp(join(tmpdir(), "ep-web-e2e-backup-"));
  const program = fileURLToPath(SERVER);
  const key = (await promisify(execFile)(program, ["backup-key"])).stdout.trim();
  const common = { EP_DATA_DIR: data, EP_WEB_DIR: fileURLToPath(DIST), NO_COLOR: "1", ...settings };
  const withBackup = { ...common, EP_BACKUP_DIR: backups, EP_BACKUP_KEY: key };
  let process;
  let isSetUp = false;
  let wholeLog = "";
  const start = async (listen, env = common) => {
    process = spawn(program, { env: { ...env, EP_LISTEN: listen } });
    let log = "";
    return new Promise((resolve, reject) => {
      const read = (part) => {
        log += part;
        wholeLog += part;
        const address = log.match(/127\.0\.0\.1:\d+/)?.[0];
        const code = log.match(/Einmalcode[^:]*: (\S+)/)?.[1];
        if (address && (code || isSetUp)) resolve({ address, code });
      };
      process.stdout.on("data", read);
      process.stderr.on("data", read);
      process.on("error", reject);
      // Ohne Frist bliebe der ganze Lauf stehen, wenn sich der Text ändert.
      setTimeout(() => reject(new Error(`Der Server wird nicht bereit: ${log}`)), 20_000).unref();
      process.on("exit", () => reject(new Error(`Der Server ist beendet: ${log}`)));
    });
  };
  const halt = async () => {
    if (process.exitCode !== null || process.signalCode !== null) return;
    const exit = once(process, "exit");
    process.kill("SIGKILL");
    await exit;
  };
  const { address, code } = await start(listen);
  isSetUp = true;
  let saved;
  return {
    url: `http://${address}/`,
    code,
    halt,
    database: join(data, "event-planner.db"),
    log: () => wholeLog,
    restart: () => start(address),
    backup: async () => {
      await halt();
      // Vor einem Update entsteht von selbst ein Backup.
      await writeFile(join(data, "server-version"), "0.0.0");
      await start(address, withBackup);
      saved = join(backups, (await readdir(backups)).sort().at(-1));
    },
    // Ruft einen Befehl des Programms auf und liefert seine Ausgabe.
    run: async (...args) => (await promisify(execFile)(program, args, { env: common })).stdout,
    restore: async () => {
      await halt();
      await promisify(execFile)(program, ["restore", saved], { env: withBackup });
      await start(address);
    },
    stop: async () => {
      await halt();
      for (const folder of [data, backups]) await rm(folder, { recursive: true });
    },
  };
}
const ANY_PORT = "127.0.0.1:0";

/**
 * Wie `serveApp`, aber hinter einem Proxy mit HTTPS wie im Betrieb. `url` ist die Adresse im
 * Internet, `localUrl` die im lokalen Netz. Das Zertifikat entsteht für jeden Lauf neu, darum
 * braucht der Test `ignoreHTTPSErrors`.
 */
export async function serveBehindProxy() {
  const folder = await mkdtemp(join(tmpdir(), "ep-web-e2e-tls-"));
  const [key, cert] = [join(folder, "key.pem"), join(folder, "cert.pem")];
  const args = ["req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes", "-days", "2"];
  await promisify(execFile)("openssl", [...args, "-subj", `/CN=${INTERNET}`, "-keyout", key, "-out", cert]);
  const tls = { key: await readFile(key), cert: await readFile(cert) };
  await rm(folder, { recursive: true });

  const app = await serveApp();
  const forward = ({ method, url, headers }) =>
    httpRequest(new URL(url, app.url), { method, headers: { ...headers, "x-forwarded-proto": "https" } });
  const proxy = createHttpsServer(tls, (request, response) => {
    const onward = forward(request);
    onward.on("response", (answer) => answer.pipe(response.writeHead(answer.statusCode, answer.headers)));
    onward.on("error", () => response.destroy());
    request.pipe(onward);
  });
  proxy.on("upgrade", (request, socket, early) => {
    const onward = forward(request);
    onward.on("upgrade", (answer, server, first) => {
      const lines = Object.entries(answer.headers).map(([name, value]) => `${name}: ${value}\r\n`);
      socket.write(`HTTP/1.1 101 Switching Protocols\r\n${lines.join("")}\r\n`);
      // Was die andere Seite gleich mitschickt, liefert Node getrennt. Es darf nicht verloren gehen.
      socket.write(first);
      server.write(early);
      for (const [from, to] of [[server, socket], [socket, server]]) {
        from.on("error", () => to.destroy());
        from.pipe(to);
      }
    });
    onward.on("response", () => socket.destroy());
    onward.on("error", () => socket.destroy());
    onward.end();
  });
  await new Promise((resolve) => proxy.listen(0, "127.0.0.1", resolve));
  const { port } = proxy.address();
  return {
    ...app,
    url: `https://${INTERNET}:${port}/`,
    localUrl: `https://${LOCAL}:${port}/`,
    stop: async () => {
      proxy.closeAllConnections();
      await Promise.all([new Promise((resolve) => proxy.close(resolve)), app.stop()]);
    },
  };
}

/** Bleibt ein Test hängen, soll wenigstens sein Name dastehen. */
const LIMIT = 3 * 60 * 1000;

/** Schreibt auf, was jede offene Seite nach einem Fehler zeigt. Manche Fehler gibt es nur auf GitHub. */
async function describe(contexts) {
  for (const page of contexts.flatMap((context) => context.pages())) {
    // Eine abgestürzte Seite antwortet nicht mehr.
    const text = await page.locator("body").innerText({ timeout: 2000 }).catch((error) => String(error));
    console.log(`--- ${page.url()}\n${text}\n---`);
  }
}

/**
 * Startet mit leerem Browserspeicher. Unerwartete Fehler lassen den Test scheitern, auch
 * wenn der Browser etwas blockiert. Mit `mayBlock` darf er das.
 * `anotherBrowser` liefert einen zweiten Browser mit eigenem Speicher.
 * `full` nimmt den ganzen Chromium statt des schlanken, denn nur der kann
 * Benachrichtigungen.
 */
export function scenario(name, run, { serve = serveFiles, full = false, mayBlock = false, ...options } = {}) {
  test(name, { timeout: LIMIT }, async () => {
    const program = full ? (fullBrowser ??= await chromium.launch({ args, channel: "chromium" })) : browser;
    const server = await serve();
    const contexts = [];
    const crashes = [];
    const anotherBrowser = async () => {
      const context = await program.newContext({ locale: "de-DE", ...options });
      contexts.push(context);
      context.setDefaultTimeout(8000);
      context.on("weberror", (error) => crashes.push(String(error.error())));
      context.on("console", (message) => {
        if (!mayBlock && message.text().includes("Content Security Policy")) crashes.push(message.text());
      });
      const open = async (hash = "") => {
        const page = await context.newPage();
        await page.goto(server.url + hash);
        await page.locator("h1").waitFor();
        return page;
      };
      return { open, context };
    };
    try {
      await run({ ...(await anotherBrowser()), server, anotherBrowser });
      assert.deepEqual(crashes, []);
    } catch (error) {
      await describe(contexts);
      throw error;
    } finally {
      await Promise.all(contexts.map((context) => context.close()));
      await server.stop();
    }
  });
}

export const button = (page, name) => page.getByRole("button", { name, exact: true });
/** Öffnet die Auswahl für eine neue Fassung. Danach nimmt `setFiles` die Datei an. */
export async function openVersionChoice(page, name) {
  const [choice] = await Promise.all([page.waitForEvent("filechooser"), button(page, `Neue Fassung: ${name}`).click()]);
  return choice;
}
/** Klappt die Liste eines Hinweises unten im Bild auf und liefert ihn. */
export async function openHint(page, name) {
  const hint = page.getByRole("region", { name });
  await hint.locator("details:not([open]) > summary").click();
  return hint;
}
export const heading = (page, name) => page.getByRole("heading", { level: 1, name, exact: true });

export async function createProject(page, { name, location = "", first = "2027-01-14", last = "2027-01-18" }) {
  await button(page, "Neues Projekt").click();
  await page.getByLabel("Name", { exact: true }).fill(name);
  await page.getByLabel("Location").fill(location);
  await page.getByLabel("Von, mit Aufbau").fill(first);
  await page.getByLabel("Bis, mit Abbau").fill(last);
  await button(page, "Anlegen").click();
  await heading(page, name).waitFor();
}

export const nav = (page, name) => page.getByRole("navigation", { name: "Hauptmenü" }).getByRole("link", { name }).click();

export async function createStock(page, { title, quantity, place = "", specifics = "" }) {
  await nav(page, "Material");
  await button(page, "Neues Material").click();
  await page.getByLabel("Titel", { exact: true }).fill(title);
  await page.getByLabel("Stückzahl").fill(String(quantity));
  await page.getByLabel("Standort", { exact: true }).fill(place);
  await page.getByLabel("Besonderheiten").fill(specifics);
  await button(page, "Anlegen").click();
  await page.getByRole("dialog").waitFor({ state: "detached" });
}

export async function openProject(page, name) {
  await nav(page, "Projekte");
  await page.getByRole("link", { name: new RegExp(name) }).click();
  await heading(page, name).waitFor();
}

/** Drei Schritte ab der Projektseite: öffnen, Menge eingeben, bestätigen. */
export async function plan(page, title, quantity) {
  await button(page, "Material einplanen").click();
  await page.getByRole("dialog").getByLabel(title).fill(String(quantity));
  await button(page, "Einplanen").click();
  await page.getByRole("dialog").waitFor({ state: "detached" });
}

/** Prüft, dass nichts übersteht und alles groß genug zum Tippen ist. */
export async function assertFitsPhone(page) {
  const problems = await page.evaluate(async () => {
    // Erst wenn der Browser den Text anordnet, fängt er an, die Schrift zu laden.
    // Bis sie da ist, gilt eine andere mit anderer Breite.
    document.body.getBoundingClientRect();
    await document.fonts.ready;
    const found = [];
    if (document.documentElement.scrollWidth > innerWidth) found.push("breiter als der Bildschirm");
    for (const element of document.querySelectorAll("a, button, input, select, textarea, summary")) {
      // Bei Haken zählt die ganze Beschriftung, denn sie lässt sich mit antippen.
      const target = element.matches("[type=checkbox], [type=radio]") ? element.closest("label") : element;
      const { height, width, right } = target.getBoundingClientRect();
      const isCut = element.matches("a, button") && element.scrollWidth > element.clientWidth + 1;
      if (width > 0 && (height < 44 || right > innerWidth || isCut)) found.push(element.outerHTML.slice(0, 80));
    }
    return found;
  });
  assert.deepEqual(problems, []);
}

export const PASSWORD = "nur-fuer-diesen-test";

/** Füllt die Ersteinrichtung aus. Danach fragt die Seite nach Keycloak. */
export async function fillSetUp(page, server) {
  await heading(page, "Server einrichten").waitFor();
  await page.getByLabel("Einmalcode").fill(server.code);
  await page.getByLabel("Name").fill("Kim");
  await page.getByLabel("Neues Passwort, mindestens 12 Zeichen").fill(PASSWORD);
  await page.getByLabel("Neues Passwort wiederholen").fill(PASSWORD);
  await button(page, "Einrichten").click();
}

/** Legt den Admin Kim über die Seite an, ohne Keycloak. Danach ist Kim angemeldet. */
export async function setUp(page, server) {
  await fillSetUp(page, server);
  await button(page, "Später").click();
  await heading(page, "Projekte").waitFor();
}

export async function signIn(page, name, password = PASSWORD) {
  await heading(page, "Anmelden").waitFor();
  await page.getByLabel("Name").fill(name);
  await page.getByLabel("Passwort").fill(password);
  await button(page, "Anmelden").click();
}

export const signOut = async (page, confirm) => {
  await button(page, "Abmelden").click();
  await page.getByRole("dialog").getByRole("button", { name: confirm }).click();
  await heading(page, "Anmelden").waitFor();
};

/** Schaltet als angemeldeter Admin ein Recht ein oder mit `enabled = false` aus. */
export const grant = (page, name, permission, enabled = true) =>
  page.evaluate(
    async ([name, permission, enabled]) => {
      const accounts = await (await fetch("api/accounts")).json();
      const account = accounts.find((one) => one.name === name).id;
      const headers = { "content-type": "application/json" };
      const body = JSON.stringify({ account, permission, enabled });
      const answer = await fetch("api/accounts/permission", { method: "PUT", headers, body });
      if (!answer.ok) throw new Error(`Status ${answer.status}`);
    },
    [name, permission, enabled],
  );

/** Damit sieht ein Konto alles, was für es bestimmt ist, und ändert nichts. */
export const READING = ["read_projects", "read_files", "download_files", "read_material", "read_wiki", "read_chat", "read_direct", "read_gdtf", "read_plugins"];

/** Legt über die Schnittstelle ein weiteres Konto mit diesen Rechten an. */
export async function createAccount(page, name, permissions = READING) {
  await page.evaluate(
    async ([name, password]) => {
      const headers = { "content-type": "application/json" };
      const answer = await fetch("api/accounts", { method: "POST", headers, body: JSON.stringify({ name, password }) });
      if (!answer.ok) throw new Error(`Status ${answer.status}`);
    },
    [name, PASSWORD],
  );
  for (const permission of permissions) await grant(page, name, permission);
}
