const create = async (name) => {
  await click("Neues Projekt");
  await until("Fenster", () => document.querySelector("dialog[open]"));
  fill("Name", name);
  fill("Von", "2027-01-14");
  fill("Bis", "2027-01-18");
  await click("Anlegen");
  // Der Name allein genügt nicht: „Nur auf diesem Rechner“ steht auch in der Seitenleiste.
  await until(name, () => document.querySelector("h1")?.textContent === name);
};

// Dieses Projekt kennt der Server nie.
await shows("Mit oder ohne Server arbeiten?");
await click("Ohne Server arbeiten");
await create("Nur auf diesem Rechner");

await click("Mit Server verbinden");
await shows("Mit oder ohne Server arbeiten?");
fill("Adresse des Servers", SERVER);
await click("Mit Server verbinden");
await shows("Server einrichten");
fill("Einmalcode", CODE);
fill("Name", "Kim");
fill("Neues Passwort, mindestens 12 Zeichen", "nur für Tests erfunden");
fill("Neues Passwort wiederholen", "nur für Tests erfunden");
await click("Einrichten");
await shows("Verbunden");
await create("Winterklang");

// Klappt die Suche nicht, zeigt die Seite nichts. Hier kommt der Grund heraus.
const found = await window.__TAURI__.core.invoke("find_update");
check("Kein Update gefunden", found !== null);
await shows("Neue Version");
await click("Update");
// Ab hier endet die App von selbst, oder sie nennt ein Problem.
for (;;) {
  const problem = document.querySelector("dialog .problem")?.textContent;
  if (problem) throw new Error(problem);
  await new Promise((resolve) => setTimeout(resolve, 200));
}
