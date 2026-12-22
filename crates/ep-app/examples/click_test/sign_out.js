// Nach dem Neustart ist die Person noch angemeldet.
await shows("Winterklang");
await shows("Verbunden");
await click("Abmelden");
const dialog = await until("Fenster", () => document.querySelector("dialog[open]"));
[...dialog.querySelectorAll("button")].find((e) => e.textContent.trim() === "Abmelden").click();
// Danach lädt sich die Seite neu.
