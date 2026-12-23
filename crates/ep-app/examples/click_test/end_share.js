// Der Download kam an, obwohl das Fenster zu war.
await shows("Fertig geladen.");
await click("Um 1 Stunde verlängern");
// Ein Admin trägt die Adresse im lokalen Netz ein, und der Code wechselt sofort.
await click("Adresse eintragen");
await shows("Adresse, zum Beispiel https://lan.example.com");
fill("Adresse, zum Beispiel", "https://lan.example.com");
await click("Speichern");
await shows("https://lan.example.com/s/");
await click("Beenden");
await until("Ende", () => !document.querySelector(".share"));
