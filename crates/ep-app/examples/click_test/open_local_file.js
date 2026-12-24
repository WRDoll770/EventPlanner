// Nach dem Neustart, siehe `add_local_file.js`.
await openFiles();
await viewRedPlan("Rigging.pdf");
(await until("Herunterladen", () => document.querySelector("button[aria-label='Herunterladen: Rigging.pdf']:enabled"))).click();
await shows("„Rigging.pdf“ liegt jetzt bei deinen Downloads.");
