// Ohne Server geht der behaltene Plan auf, alles andere wartet.
const project = await until("Projekt", () => document.querySelector("a[href^='#/projekte/']"));
location.hash = `${project.hash}/dateien`;
await shows("Du bist offline.");
await shows("Was offline verfügbar ist, geht trotzdem auf.");
await click("Ansehen");
const canvas = await until("Seite", () => document.querySelector(".sheet canvas"));
const color = canvas.getContext("2d").getImageData(canvas.width / 2, canvas.height / 2, 1, 1).data;
check(`Farbe: ${color}`, color[0] > 200 && color[1] < 60 && color[2] < 60);
await click("Schließen");
await until("Fenster zu", () => !document.querySelector("dialog[open]"));
await click("Offline");
await click("Nicht mehr behalten");
await until("Kopie weg", () => !document.body.innerText.includes("Offline verfügbar"));
const view = [...document.querySelectorAll("button")].find((e) => e.textContent.trim() === "Ansehen");
check("Ohne Kopie geht nichts auf", view.disabled);
