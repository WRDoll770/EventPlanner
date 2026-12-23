// Beim ersten Start fragt die App.
await shows("Mit oder ohne Server arbeiten?");
// Website und App sind aus demselben Commit gebaut.
await shows(`Version ${VERSION}`);
await click("Ohne Server arbeiten");
await shows("Noch kein Projekt");
await shows("Nur auf diesem Rechner");
await click("Neues Projekt");
await until("Fenster", () => document.querySelector("dialog[open]"));
fill("Name", "Winterklang");
fill("Location", "Stadthalle");
fill("Von", "2027-01-14");
fill("Bis", "2027-01-18");
await click("Anlegen");
await shows("14. bis 18. Jan. 2027 (5 Tage)");
await shows("1 Eintrag wartet auf einen Server");
// In der App kann kein Browser aufräumen, also gibt es nichts zu warnen.
check("Warnung vor dem Browser", !document.body.innerText.includes("Dein Browser darf"));
// Die App hat gespeichert, nicht das Fenster. Nur große Modelle liegen dort.
const databases = await indexedDB.databases();
check("Daten liegen im Fenster statt in der App", databases.every(({ name }) => name === "event-planner-models"));

await openModels();
await shows("Noch kein 3D-Modell");
const chosen = new DataTransfer();
chosen.items.add(await hall());
const picker = document.getElementById("model-file");
picker.files = chosen.files;
picker.dispatchEvent(new Event("change", { bubbles: true }));
await shows("Das Modell liegt nur auf diesem Rechner.");
await visitModel();

await click(`Version ${VERSION}`);
await shows("Diese App");
await shows("Gerade nicht bekannt");
location.hash = "#/";
await shows("Winterklang");

// Gleich nach dem Setzen schließt der Test die App, während der Speicher noch zwei
// Sekunden beschäftigt ist. Trotzdem darf der Startpunkt nicht fehlen, siehe `find.js`.
await openModels();
await click("Modell öffnen");
await until("Viewer", () => document.querySelector(".mv.ready"));
await storedModels(false, async (models, finished) => {
  const keys = await finished(models.getAllKeys());
  await finished(models.delete(keys.find((key) => key.endsWith("/start"))));
});
check("Startpunkt ist noch da", !(await storedModels(false, (models, finished) => finished(models.getAllKeys()))).some((key) => key.endsWith("/start")));
let isBusy = false;
storedModels(false, async (models, finished) => {
  for (const end = Date.now() + 2000; Date.now() < end;) isBusy = (await finished(models.count())) > 0;
});
await until("Speicher beschäftigt", () => isBusy);
await click("Hier starten");
