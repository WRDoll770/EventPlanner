await shows("Winterklang");
await click("Mit Server verbinden");
await shows("Mit oder ohne Server arbeiten?");
fill("Adresse des Servers", "http://127.0.0.1:9");
await click("Mit Server verbinden");
await shows("Der Server ist nicht erreichbar");
fill("Adresse des Servers", SERVER);
await click("Mit Server verbinden");

await shows("Server einrichten");
fill("Einmalcode", CODE);
fill("Name", "Kim");
fill("Neues Passwort, mindestens 12 Zeichen", "nur für Tests erfunden");
fill("Neues Passwort wiederholen", "nur für Tests erfunden");
await click("Einrichten");
await shows("Verbunden");

// Von allein kommt nichts auf den Server.
await shows("Noch kein Projekt");
await shows("1 Projekt liegt nur auf diesem Rechner.");
await click("Projekte auswählen");
await until("Fenster", () => document.querySelector("dialog[open]"));
await click("Übernehmen");
await shows("Wähl mindestens ein Projekt aus.");
document.querySelector("dialog input[type=checkbox]").click();
await click("Übernehmen");
await shows("1 Projekt übernommen.");
await until("Fenster zu", () => !document.querySelector("dialog[open]"));
await shows("Winterklang");
await shows("Alles ist auf dem Server");
check("Hinweis bleibt", !document.body.innerText.includes("nur auf diesem Rechner"));

// Das Modell kommt mit und ist danach für alle da.
await openModels();
await shows("Alle im Projekt sehen dieses Modell.");
check("Modell bleibt zurück", (await storedModels(false, (models, finished) => finished(models.getAllKeys()))).length === 0);
await shows("Alles ist auf dem Server");
location.hash = "#/";
await shows("Winterklang");

// Die Datei aus der Zeit ohne Server auch.
await openFiles();
await viewRedPlan("Rigging.pdf");
await until("Freigaben", () => document.querySelector("button[aria-label='Zugriff: Rigging.pdf']"));
check("Datei wartet noch", !document.body.innerText.includes("Aus der Zeit ohne Server"));
location.hash = "#/";
await shows("Winterklang");

// Über die App erreicht die Seite nur die Schnittstelle dieses Servers.
for (const path of ["health", "http://127.0.0.1:9/api/x"]) {
  const request = { method: "GET", path, body: null };
  const answer = await window.__TAURI__.core.invoke("request", { request }).then(() => "erlaubt", String);
  check(`${path}: ${answer}`, answer.includes("Ungültiges"));
}

// Die App meldet zurück, ob jemand die Benachrichtigung angeklickt hat.
for (const title of ["angeklickt", "übersehen"]) {
  const isClicked = await window.__TAURI__.core.invoke("show_notification", { title, text: "<b>Text</b>" });
  check(`Benachrichtigung „${title}“: ${isClicked}`, isClicked === (title === "angeklickt"));
}

// Kalender-Apps brauchen die Adresse des Servers und nicht die der Oberfläche.
location.hash = "#/konto";
await shows("Projekte im Kalender");
fill("Für welches Gerät?", "Handy");
await click("App-Passwort anlegen");
await shows("Neues App-Passwort für „Handy“");
const address = document.querySelector(".fresh-login code").textContent;
check(`Adresse ${address}`, address === SERVER);
location.hash = "#/keycloak";
await shows(`Das geht nur im Browser. Öffne dort ${SERVER}`);

// Dieser PC meldet sich beim Server kurz nach der Anmeldung.
location.hash = "#/temporaerer-server";
await shows("Noch ist kein PC festgelegt.");
await until("dieser PC", () => {
  if (document.body.innerText.includes("(dieser PC)")) return true;
  [...document.querySelectorAll("button")].find((e) => e.textContent === "Liste aktualisieren")?.click();
});
document.querySelector("main input[type=radio]").click();
document.querySelector("main input[type=checkbox]").click();
await click("Speichern");
await shows("Der PC von Kim ist festgelegt. Damit");
// Hier hat niemand angefragt. Die Aufrufe kommen trotzdem in der App an.
const invoke = window.__TAURI__.core.invoke;
const refusal = await invoke("decide_device", { device: "7".repeat(32), decision: "accept" }).then(() => "erlaubt", String);
check(`Annahme ohne Anfrage: ${refusal}`, refusal.includes("Anfrage"));
await invoke("kick_all_devices", {});
await invoke("ask_temp_server", {});
await invoke("allow_bridge", { allowed: false });
location.hash = "#/";
await shows("Winterklang");

// Server und App stammen hier aus demselben Bau.
await click(`Version ${VERSION}`);
await until("Version des Servers", () => {
  const shown = [...document.querySelectorAll(".facts dd")].map((e) => e.textContent);
  return shown.length === 2 && shown.every((text) => text === VERSION);
});
location.hash = "#/";
await shows("Winterklang");
