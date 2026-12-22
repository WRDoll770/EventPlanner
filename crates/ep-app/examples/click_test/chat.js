// Ein Bild und eine Datei im Chat des Projekts, die Bytes gehen dabei durch die App.
const project = await until("Projekt", () => document.querySelector("a[href^='#/projekte/']"));
location.hash = `${project.hash}/chat`;
const input = await until("Dateiauswahl", () => document.querySelector("input[type=file]:not([capture])"));
const canvas = document.createElement("canvas");
[canvas.width, canvas.height] = [300, 200];
canvas.getContext("2d").fillRect(20, 20, 200, 100);
const photo = await new Promise((resolve) => canvas.toBlob(resolve, "image/png"));
// Mehr als ein Teil, und jeder Wert eines Bytes kommt vor.
const plan = Uint8Array.from({ length: 1_500_000 }, (_, index) => index % 251);
const chosen = new DataTransfer();
chosen.items.add(new File([photo], "Bühne.png"));
chosen.items.add(new File([plan], "Plan: Licht.pdf"));
input.files = chosen.files;
input.dispatchEvent(new Event("change", { bubbles: true }));
await until("Angehängtes", () => document.querySelectorAll(".picked li").length === 2);
await click("Senden");
const image = await until("Bild", () => document.querySelector(".picture img"));
await until("Vorschau", () => image.complete && image.naturalWidth === 300);
for (const name of ["Plan_ Licht.pdf", "Plan_ Licht (2).pdf"]) {
  await click("Herunterladen");
  await shows(`„${name}“ liegt jetzt bei deinen Downloads.`);
}
// Andere Ordner und Server bleiben zu.
const { invoke } = window.__TAURI__.core;
const refused = await invoke("send_bytes", new Uint8Array(1), { headers: { path: "health" } }).then(() => "erlaubt", String);
check(`send_bytes: ${refused}`, refused.includes("Ungültiges"));
location.hash = "#/";
await shows("Alles ist auf dem Server");
