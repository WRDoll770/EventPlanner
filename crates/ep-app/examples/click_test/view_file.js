// Ein PDF bei den Dateien des Projekts ansehen. Der Inhalt kommt durch die App.
await openFiles();
await addFile(redPlan("Bühnenplan.pdf"));
await viewRedPlan("Bühnenplan.pdf");
location.hash = "#/";
await shows("Alles ist auf dem Server");
