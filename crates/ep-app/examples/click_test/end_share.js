// Der Download kam an, obwohl das Fenster zu war.
await shows("Fertig geladen.");
await click("Um 1 Stunde verlängern");
await click("Beenden");
await until("Ende", () => !document.querySelector(".share"));
