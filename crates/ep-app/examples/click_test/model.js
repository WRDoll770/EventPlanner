// Als hätte jemand anderes das Modell gewählt: Hier liegt es noch nicht.
await shows("Winterklang");
await storedModels(true, async (models, finished) => {
  for (const key of await finished(models.getAllKeys())) await finished(models.delete(key));
});
await openModels();
await shows("Es wird beim ersten Öffnen geladen");
await visitModel();
await shows("Es ist auf diesem Gerät gespeichert");
location.hash = "#/";
await shows("Alles ist auf dem Server");
