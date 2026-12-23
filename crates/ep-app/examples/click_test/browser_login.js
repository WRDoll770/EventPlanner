await shows("Passwort vergessen?");
await click("Mit dem Konto deines Teams anmelden");
await shows("Dein Browser öffnet sich.");
// Beim ersten Mal meldet sich im Browser niemand an.
await click("Abbrechen");
await shows("Passwort vergessen?");
await window.__TAURI__.core.invoke("show_notification", { title: "Browser benutzen", text: "" });
await click("Mit dem Konto deines Teams anmelden");
// Danach geht es ohne einen Klick weiter. Das neue Konto hat noch keine Rechte und
// sieht deshalb auch das Projekt auf dem Server nicht.
await shows("Verbunden");
await shows("robin");
await shows("Dir fehlen hier die Rechte");
check("Projekt ohne Leserecht zu sehen", !document.body.innerText.includes("Winterklang"));
