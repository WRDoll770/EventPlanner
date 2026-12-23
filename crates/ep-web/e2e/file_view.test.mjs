// Klicktests für das Ansehen von Dateien ohne Herunterladen mit dem echten Server.
import assert from "node:assert/strict";
import { deflateSync } from "node:zlib";
import { assertFitsPhone, button, createAccount, createProject, openProject, scenario, serveApp, setUp, signIn } from "./browser.mjs";
import { clip } from "./media.mjs";

const PHONE = { width: 390, height: 844 };
const dialog = (page) => page.getByRole("dialog");
const row = (page, name) => page.locator(".rows > li").filter({ has: page.getByText(name, { exact: true }) });
const view = (page, name) => button(page, `Ansehen: ${name}`).click();
const close = async (page) => {
  await button(page, "Schließen").click();
  await dialog(page).waitFor({ state: "detached" });
};

/** Ein PDF, dessen Seiten ganz in einer Farbe sind. */
function pdf(...colors) {
  const pages = colors.map((_, index) => `${3 + 2 * index} 0 R`);
  const objects = ["<< /Type /Catalog /Pages 2 0 R >>", `<< /Type /Pages /Count ${pages.length} /Kids [${pages.join(" ")}] >>`];
  for (const [index, color] of colors.entries()) {
    const drawing = `${color} rg 0 0 400 200 re f`;
    objects.push(`<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 200] /Contents ${4 + 2 * index} 0 R >>`);
    objects.push(`<< /Length ${drawing.length} >>\nstream\n${drawing}\nendstream`);
  }
  let text = "%PDF-1.4\n";
  const offsets = objects.map((object, index) => {
    const offset = text.length;
    text += `${index + 1} 0 obj\n${object}\nendobj\n`;
    return offset;
  });
  const start = text.length;
  const table = offsets.map((offset) => `${String(offset).padStart(10, "0")} 00000 n \n`).join("");
  text += `xref\n0 ${objects.length + 1}\n0000000000 65535 f \n${table}`;
  text += `trailer\n<< /Size ${objects.length + 1} /Root 1 0 R >>\nstartxref\n${start}\n%%EOF\n`;
  return Buffer.from(text, "latin1");
}

/** Ein rotes Bild. */
function png(width, height) {
  const crc = (bytes) => {
    let sum = ~0;
    for (const byte of bytes) {
      sum ^= byte;
      for (let bit = 0; bit < 8; bit++) sum = (sum >>> 1) ^ (sum & 1 ? 0xedb88320 : 0);
    }
    return ~sum >>> 0;
  };
  const chunk = (type, data) => {
    const body = Buffer.concat([Buffer.from(type), data]);
    const [size, sum] = [Buffer.alloc(4), Buffer.alloc(4)];
    size.writeUInt32BE(data.length);
    sum.writeUInt32BE(crc(body));
    return Buffer.concat([size, body, sum]);
  };
  const header = Buffer.alloc(13);
  header.writeUInt32BE(width, 0);
  header.writeUInt32BE(height, 4);
  header.set([8, 2], 8);
  const line = Buffer.concat([Buffer.alloc(1), Buffer.from([255, 0, 0].concat(...Array(width - 1).fill([255, 0, 0])))]);
  const pixels = deflateSync(Buffer.concat(Array(height).fill(line)));
  return Buffer.concat([Buffer.from("\x89PNG\r\n\x1a\n", "latin1"), chunk("IHDR", header), chunk("IDAT", pixels), chunk("IEND", Buffer.alloc(0))]);
}

const FILES = {
  [clip.name]: clip.buffer,
  "Bühne.png": png(1200, 600),
  "Plan.pdf": pdf("1 0 0", "0 0 1", "0 1 0"),
  "Kabel.txt": "Zeile 1\n<b>kein Fett</b>\n",
  // Aus einem alten Windows-Programm.
  "Patch.csv": Buffer.from("B\xfchne;1", "latin1"),
  "Kaputt.pdf": "%PDF-1.7 und dann nichts",
  "Getarnt.txt": Buffer.from("PK\x03\x04\0\0", "latin1"),
  "Alles.zip": Buffer.from("PK\x03\x04\0\0", "latin1"),
  "Logo.svg": "<svg xmlns='http://www.w3.org/2000/svg'/>",
};

async function openFiles(page) {
  await openProject(page, "Stadtfest");
  await page.getByRole("navigation", { name: "Bereiche des Projekts" }).getByRole("link", { name: "Dateien" }).click();
  await page.getByRole("heading", { level: 2, name: "Dateien", exact: true }).waitFor();
}

/** Kim ist Admin und lädt alles hoch. Alex darf nur lesen, aber alle Dateien. */
async function start({ open, server, anotherBrowser }) {
  const kim = await open();
  await setUp(kim, server);
  await createProject(kim, { name: "Stadtfest" });
  await createAccount(kim, "Alex", ["read_projects", "read_files", "view_all_files"]);
  await openFiles(kim);
  const files = Object.entries(FILES).map(([name, content]) => ({ name, mimeType: "application/octet-stream", buffer: Buffer.from(content) }));
  await kim.locator('input[type=file][aria-label="Dateien hochladen"]').setInputFiles(files);
  for (const name of Object.keys(FILES)) await row(kim, name).waitFor();
  await kim.getByText("Alles ist auf dem Server").waitFor();
  const alex = await (await anotherBrowser()).open();
  await signIn(alex, "Alex");
  await openFiles(alex);
  await row(alex, "Plan.pdf").waitFor();
  return { kim, alex };
}

/** Die Farbe in der Mitte einer Seite, sobald sie gezeichnet ist. */
async function color(page, name) {
  const canvas = dialog(page).getByRole("img", { name }).locator("canvas");
  await canvas.waitFor();
  return canvas.evaluate((canvas) => {
    const pixel = canvas.getContext("2d").getImageData(canvas.width / 2, canvas.height / 2, 1, 1);
    return [...pixel.data.slice(0, 3)];
  });
}

scenario("Bild, PDF und Text ansehen, ohne herunterladen zu dürfen", async (tools) => {
  const { kim, alex } = await start(tools);
  const requests = [];
  alex.on("request", (request) => requests.push(request.url()));
  for (const name of ["Alles.zip", "Logo.svg"]) assert.equal(await button(alex, `Ansehen: ${name}`).count(), 0);

  for (const size of [null, PHONE]) {
    if (size) await alex.setViewportSize(size);
    await view(alex, "Bühne.png");
    const picture = dialog(alex).getByRole("img", { name: "Bühne.png" });
    await picture.waitFor();
    await alex.waitForFunction(() => document.querySelector(".shown-file img").naturalWidth === 1200);
    const before = (await picture.boundingBox()).width;
    await button(alex, "Größer").click();
    await dialog(alex).getByText("150 %").waitFor();
    assert.ok((await picture.boundingBox()).width > before);
    await dialog(alex).getByText("Zum Herunterladen fehlt dir das Recht „Dateien herunterladen“.").waitFor();
    assert.equal(await dialog(alex).getByRole("link").count(), 0);
    await assertFitsPhone(alex);
    await close(alex);

    await view(alex, "Plan.pdf");
    assert.deepEqual(await color(alex, "Seite 1 von 3"), [255, 0, 0]);
    // Größer heißt auch schärfer.
    const width = () => alex.evaluate(() => document.querySelector(".sheet canvas")?.width ?? 0);
    const small = await width();
    await button(alex, "Größer").click();
    await alex.waitForFunction((small) => document.querySelector(".sheet canvas")?.width > 1.3 * small, small);
    await dialog(alex).getByRole("img", { name: "Seite 3 von 3" }).scrollIntoViewIfNeeded();
    assert.deepEqual(await color(alex, "Seite 3 von 3"), [0, 255, 0]);
    await assertFitsPhone(alex);
    await close(alex);
  }

  await view(alex, "Kabel.txt");
  const text = dialog(alex).getByRole("region", { name: "Kabel.txt" });
  await text.waitFor();
  assert.equal(await text.textContent(), "Zeile 1\n<b>kein Fett</b>\n");
  await close(alex);
  await view(alex, "Patch.csv");
  await dialog(alex).getByText("Bühne;1").waitFor();
  await close(alex);

  // Videos laufen direkt vom Server.
  await view(alex, clip.name);
  const video = dialog(alex).getByLabel(clip.name, { exact: true });
  await alex.waitForFunction(() => document.querySelector("dialog video")?.videoWidth === 160);
  await video.evaluate((video) => video.play());
  await alex.waitForFunction(() => document.querySelector("dialog video").currentTime > 0.5);
  await assertFitsPhone(alex);
  await close(alex);

  await view(alex, "Kaputt.pdf");
  await dialog(alex).getByText("Diese Datei lässt sich hier nicht anzeigen.").waitFor();
  await close(alex);
  // Ein umbenanntes Archiv gibt der Server nicht heraus.
  await view(alex, "Getarnt.txt");
  await dialog(alex).getByRole("alert").getByText("Dateien herunterladen").waitFor();
  await close(alex);
  const contents = requests.filter((url) => url.includes("api/files/content"));
  assert.ok(contents.length > 0 && contents.every((url) => url.includes("show=true")), contents.join("\n"));

  // Wer herunterladen darf, kann es auch aus der Ansicht.
  await view(kim, "Kabel.txt");
  await dialog(kim).getByRole("link", { name: "Herunterladen: Kabel.txt" }).waitFor();
  await close(kim);

  await tools.server.halt();
  await alex.getByText("Du bist offline. Ansehen, Hoch- und Herunterladen gehen").waitFor({ timeout: 40_000 });
  assert.ok(await button(alex, "Ansehen: Plan.pdf").isDisabled());
}, { serve: serveApp });

scenario("Die Dateiliste zeigt kleine Bilder und lädt sie nur einmal", async (tools) => {
  const { kim, alex } = await start(tools);
  const small = (page, name) => row(page, name).locator(".thumbnail");
  /** Die Farbe in der Mitte des kleinen Bildes. */
  const middle = (image) =>
    image.evaluate(async (image) => {
      await image.decode();
      const canvas = document.createElement("canvas");
      [canvas.width, canvas.height] = [image.naturalWidth, image.naturalHeight];
      const context = canvas.getContext("2d");
      context.drawImage(image, 0, 0);
      return [canvas.width, canvas.height, ...context.getImageData(72, 72, 1, 1).data.slice(0, 3)];
    });
  const [width, height, red, green, blue] = await middle(small(alex, "Bühne.png").locator("img"));
  assert.deepEqual([width, height], [144, 144]);
  assert.ok(red > 240 && green < 15 && blue < 15, `${red} ${green} ${blue}`);
  // Geladen wird erst, was zu sehen ist. Vom Video bleibt nur das erste Bild.
  await small(alex, clip.name).scrollIntoViewIfNeeded();
  const frame = await middle(small(alex, clip.name).locator("img"));
  assert.ok(Math.min(...frame.slice(2)) < 200, `Das Bild vom Video ist leer: ${frame}`);
  assert.equal(await alex.locator(".thumbnail video").count(), 0);
  // Alles andere zeigt die Endung und lädt dafür nichts.
  for (const [name, ending] of [["Plan.pdf", "PDF"], ["Alles.zip", "ZIP"], ["Logo.svg", "SVG"]]) {
    assert.equal(await small(alex, name).textContent(), ending);
  }

  // Kommt etwas dazu, entsteht die Liste neu. Die Bilder sind dann schon da.
  const requests = [];
  alex.on("request", (request) => requests.push(request.url()));
  const loading = alex.waitForRequest(/api\/files\/content/);
  await kim.locator('input[type=file][aria-label="Dateien hochladen"]').setInputFiles([
    { name: "Falsch.png", mimeType: "image/png", buffer: Buffer.from("\x89PNG\r\n\x1a\nkaputt", "latin1") },
  ]);
  await row(alex, "Falsch.png").waitFor();
  await small(alex, "Bühne.png").locator("img").waitFor();
  await small(alex, clip.name).locator("img").waitFor();
  assert.equal(await small(alex, "Falsch.png").textContent(), "PNG");
  await small(alex, "Falsch.png").scrollIntoViewIfNeeded();
  await loading;
  assert.equal(new Set(requests.filter((url) => url.includes("api/files/content"))).size, 1, requests.join("\n"));

  await small(alex, "Bühne.png").click();
  await dialog(alex).getByRole("img", { name: "Bühne.png" }).waitFor();
  await close(alex);
  await alex.setViewportSize(PHONE);
  await assertFitsPhone(alex);
}, { serve: serveApp });
