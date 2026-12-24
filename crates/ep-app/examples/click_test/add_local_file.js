// Ganz ohne Server bleibt eine Datei auf diesem Rechner und ist nach dem Neustart noch da.
await openFiles();
await shows("Deine Dateien liegen nur auf diesem Rechner.");
await addFile(redPlan("Rigging.pdf"));
await shows("„Rigging.pdf“ ist hinzugefügt.");
await viewRedPlan("Rigging.pdf");
check("Ohne Server gibt es nichts freizugeben", !document.querySelector("button[aria-label^='Zugriff:']"));
