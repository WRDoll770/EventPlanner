await click("Kurz teilen");
await shows("Andere scannen den Code");
// Direkt nach dem Start verbindet sich die App noch. So lange ist der Knopf aus.
await until("Verbindung zum Teilen", () => document.querySelector(".share-actions button[type=submit]:enabled"));
await click("Teilen");
await shows("Bitte wähl mindestens eine Datei aus.");
await click("Dateien auswählen");
await shows("1 Datei, ");
await click("Teilen");
await shows("Gilt bis");
await shows("Lageplan.txt");
await shows("Du kannst das Fenster schließen");
await until("Code", () => document.querySelector(".share-places img, .share-places svg"));

// Eine andere Datei kann die Oberfläche der App nicht unterschieben.
const { invoke } = window.__TAURI__.core;
const wanted = { chosen: "/etc/passwd", password: null, durationMs: 1000 };
const answer = await invoke("share", wanted).then(() => "erlaubt", String);
check(`Fremde Datei: ${answer}`, answer.includes("wähl die Dateien noch einmal aus"));
const { direct, ...others } = await invoke("shares", { seen: 0 });
const overview = JSON.stringify(others);
check(`Ort oder Schlüssel in ${overview}`, !/[\\/]|key/.test(overview));
// Der Server gilt nur auf diesem Rechner. Darum bietet die App die Datei selbst an.
check("Kein direkter Zugang", direct.addresses.length > 0);
await shows(`${direct.addresses[0].server}/s/`);
await shows("Dieser Rechner schickt die Dateien direkt");
