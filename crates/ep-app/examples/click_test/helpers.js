/** Bricht die Oberfläche ab, bleibt sie vielleicht stehen, ohne etwas zu sagen. */
const crashes = [];
window.addEventListener("error", ({ error, message }) => {
  if (error instanceof WebAssembly.RuntimeError) crashes.push(message);
});
/** Felder und gesperrte Knöpfe, denn die stehen nicht im Text der Seite. */
const controls = () => [...document.querySelectorAll("input, textarea, select, button:disabled")].map((e) => {
  const name = e.labels?.[0]?.textContent || e.ariaLabel || e.title || e.textContent;
  if (e.tagName === "BUTTON") return `${name.trim()}: gesperrt`;
  const isSecret = e.type === "password" || /code|passwort/i.test(`${name} ${e.autocomplete}`);
  const value = ["checkbox", "radio"].includes(e.type) ? e.checked : e.value;
  return `${name.trim()}: ${isSecret ? (value ? "ausgefüllt" : "leer") : `„${value}“`}${e.disabled ? ", gesperrt" : ""}`;
});
const state = () => [
  document.body.innerText,
  "Bedienelemente:", ...controls(),
  `Abstürze der Oberfläche: ${crashes.join(" | ") || "keine"}`,
].join("\n");
const until = async (what, find, millis = 15000) => {
  const end = Date.now() + millis;
  for (;;) {
    const found = await find();
    if (found) return found;
    if (Date.now() > end) throw new Error(`„${what}“ kam nicht. Seite: ${state()}`);
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
};
const shows = (text) => until(text, () => document.body.innerText.includes(text));
/** Auf einem gesperrten Knopf bewirkt `click()` nichts, darum wartet der Test wie ein Mensch. */
const click = async (name) =>
  (await until(name, () => [...document.querySelectorAll("button, a")].find((e) => !e.disabled && [e.textContent.trim(), e.title].includes(name)))).click();
const fill = (label, value) => {
  const input = [...document.querySelectorAll("label")].find((e) => e.textContent.trim().startsWith(label)).control;
  input.value = value;
  input.dispatchEvent(new Event("input", { bubbles: true }));
};
const check = (what, isTrue) => {
  if (!isTrue) throw new Error(what);
};
/** Eine erfundene Halle als .glb mit einem Bild darin, wie es 3D-Programme ausgeben. */
const hall = async () => {
  const canvas = document.createElement("canvas");
  [canvas.width, canvas.height] = [8, 8];
  canvas.getContext("2d").fillRect(0, 0, 4, 4);
  const png = await (await new Promise((resolve) => canvas.toBlob(resolve, "image/png"))).arrayBuffer();
  const corners = [0, 1, 2, 3, 4, 5, 6, 7].map((i) => [i & 1, (i >> 1) & 1, i >> 2]);
  const places = corners.map(([x, , z]) => [x, z]);
  const faces = [0, 2, 1, 1, 2, 3, 4, 5, 6, 5, 7, 6, 0, 1, 4, 1, 5, 4, 2, 6, 3, 3, 6, 7, 0, 4, 2, 2, 4, 6, 1, 3, 5, 3, 7, 5];
  const boxes = [[[0, -0.2, 0], [12, 0.2, 10]], [[0, 0, -0.2], [12, 4, 0.2]], [[-0.2, 0, 0], [0.2, 4, 10]]];
  const scene = {
    asset: { version: "2.0" },
    scene: 0,
    scenes: [{ nodes: boxes.map((_, index) => index) }],
    nodes: boxes.map(([translation, scale]) => ({ translation, scale, mesh: 0 })),
    meshes: [{ primitives: [{ attributes: { POSITION: 0, TEXCOORD_0: 1 }, indices: 2, material: 0 }] }],
    materials: [{ pbrMetallicRoughness: { baseColorTexture: { index: 0 } }, doubleSided: true }],
    textures: [{ source: 0 }],
    images: [{ bufferView: 3, mimeType: "image/png" }],
    bufferViews: [[0, 96], [96, 64], [160, 72], [232, png.byteLength]].map(([byteOffset, byteLength]) => ({ buffer: 0, byteOffset, byteLength })),
    accessors: [
      { bufferView: 0, componentType: 5126, count: 8, type: "VEC3", min: [0, 0, 0], max: [1, 1, 1] },
      { bufferView: 1, componentType: 5126, count: 8, type: "VEC2" },
      { bufferView: 2, componentType: 5123, count: 36, type: "SCALAR" },
    ],
  };
  const padded = (parts, fill) => {
    const bytes = parts.flatMap((part) => [...new Uint8Array(part)]);
    while (bytes.length % 4) bytes.push(fill);
    return Uint8Array.from(bytes);
  };
  const binary = padded([new Float32Array(corners.flat()).buffer, new Float32Array(places.flat()).buffer, new Uint16Array(faces).buffer, png], 0);
  scene.buffers = [{ byteLength: binary.length }];
  const text = padded([new TextEncoder().encode(JSON.stringify(scene)).buffer], 32);
  const words = (...numbers) => new Uint32Array(numbers);
  return new File([words(0x46546c67, 2, 28 + text.length + binary.length, text.length, 0x4e4f534a), text, words(binary.length, 0x004e4942), binary], "halle.glb");
};
const openModels = async () => {
  const project = await until("Projekt", () => document.querySelector("a[href^='#/projekte/']"));
  location.hash = `${project.hash}/modell`;
};
/** Öffnet das Modell und macht den Anfang zum Startpunkt. Nichts davon darf gesperrt sein. */
const visitModel = async () => {
  const blocked = [];
  const note = (event) => blocked.push(`${event.effectiveDirective} ${event.blockedURI}`);
  document.addEventListener("securitypolicyviolation", note);
  await click("Modell öffnen");
  await until("Viewer", () => document.querySelector(".mv.ready"));
  await click("Hier starten");
  document.querySelector(".model-window > button").click();
  await until("Viewer zu", () => !document.querySelector(".mv"));
  document.removeEventListener("securitypolicyviolation", note);
  check(`gesperrt: ${blocked}`, blocked.length === 0);
};
/** Greift auf den Speicher der Modelle zu, mit Konto oder ohne. */
const storedModels = async (account, work) => {
  const databases = await indexedDB.databases();
  const { name } = databases.find(({ name }) => /^event-planner-models(-|$)/.test(name) && (name.length > 22) === account);
  const finished = (request) => new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
  const database = await finished(indexedDB.open(name));
  const result = await work(database.transaction("models", "readwrite").objectStore("models"), finished);
  database.close();
  return result;
};
/** Ein PDF mit einer roten Seite. */
const redPlan = (name) => {
  const drawing = "1 0 0 rg 0 0 400 200 re f";
  const plan = `%PDF-1.4
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Count 1 /Kids [3 0 R] >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 400 200] /Contents 4 0 R >> endobj
4 0 obj << /Length ${drawing.length} >>
stream
${drawing}
endstream
endobj
trailer << /Root 1 0 R >>
`;
  return new File([plan], name);
};
const openFiles = async () => {
  const project = await until("Projekt", () => document.querySelector("a[href^='#/projekte/']"));
  location.hash = `${project.hash}/dateien`;
};
/** Wählt bei den Dateien des Projekts diese aus. */
const addFile = async (file) => {
  const input = await until("Dateiauswahl", () => document.querySelector("input[type=file][multiple]"));
  const chosen = new DataTransfer();
  chosen.items.add(file);
  input.files = chosen.files;
  input.dispatchEvent(new Event("change", { bubbles: true }));
};
/** Sieht [`redPlan`] an. */
const viewRedPlan = async (name) => {
  (await until(`Ansehen: ${name}`, () => document.querySelector(`button[aria-label='Ansehen: ${name}']:enabled`))).click();
  const canvas = await until("Seite", () => document.querySelector(".sheet canvas"));
  const color = canvas.getContext("2d").getImageData(canvas.width / 2, canvas.height / 2, 1, 1).data;
  check(`Farbe: ${color}`, color[0] > 200 && color[1] < 60 && color[2] < 60);
  await click("Schließen");
  await until("Fenster zu", () => !document.querySelector("dialog[open]"));
};
