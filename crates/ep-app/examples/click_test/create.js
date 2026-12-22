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
// Die App hat gespeichert, nicht das Fenster.
const databases = await indexedDB.databases();
check("Daten liegen im Fenster statt in der App", databases.length === 0);

await click(`Version ${VERSION}`);
await shows("Diese App");
await shows("Gerade nicht bekannt");
location.hash = "#/";
await shows("Winterklang");
