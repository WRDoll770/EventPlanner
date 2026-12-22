await shows("Passwort vergessen?");
await shows(SERVER);
await click("Anderer Server oder ohne Server");
await click("Ohne Server arbeiten");
await shows("Noch kein Projekt");
// Das übergebene Projekt lässt sich hier wiederherstellen.
await click("Gelöschtes");
await shows("Winterklang");
