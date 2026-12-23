// Angemeldet geblieben, und alle Daten sind da.
await shows("Winterklang");
await shows("Verbunden");
await shows("1 Projekt liegt nur auf diesem Rechner.");
check("Update noch angeboten", (await window.__TAURI__.core.invoke("find_update")) === null);
