await shows("Winterklang");
await shows("Neue Version (5d6e7f8)");
await click("Update");
await shows("Das Update ist nicht richtig unterschrieben und wurde nicht installiert.");
await click("Schließen");
await until("Fenster zu", () => !document.querySelector("dialog[open]"));
await shows("Winterklang");
