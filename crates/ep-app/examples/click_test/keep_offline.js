// Den PDF-Plan aus dem Schritt davor offline behalten. Danach fehlt der Server.
const project = await until("Projekt", () => document.querySelector("a[href^='#/projekte/']"));
location.hash = `${project.hash}/dateien`;
await click("Offline");
await shows("bleibt sie hier lesbar");
await click("Offline behalten");
await until("Fenster zu", () => !document.querySelector("dialog[open]"));
const row = await until("Zeile", () => [...document.querySelectorAll(".row")].find((e) => e.textContent.includes("Bühnenplan.pdf")));
await until("Kopie", () => row.innerText.includes("Offline verfügbar"));
