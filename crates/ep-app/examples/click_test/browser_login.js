await shows("Passwort vergessen?");
await click("Mit dem Konto deines Teams anmelden");
await shows("Dein Browser öffnet sich.");
// Beim ersten Mal meldet sich im Browser niemand an.
await click("Abbrechen");
await shows("Passwort vergessen?");
await click("Mit dem Konto deines Teams anmelden");
// Danach geht es ohne einen Klick weiter, mit den Projekten vom Server.
await shows("Winterklang");
await shows("Verbunden");
await shows("robin");
