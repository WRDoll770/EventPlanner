const link = document.querySelector(".copy-rows dd code").textContent;
await click("Empfangen");
await shows("Füge einen Link ein");
await click("Laden");
await shows("Bitte füg den Link ein.");
await click("Anderen Ordner wählen");
const folder = await until("gewählter Ordner", async () => {
  const { folder } = await window.__TAURI__.core.invoke("received", { seen: 0 });
  return document.querySelector(".receive-folder").textContent === folder && folder;
});
check(`Ordner: ${folder}`, folder.length > 0);

fill("Link", link);
await click("Laden");
await shows("Die Datei entspricht genau dem Original.");
// Ein zweites Mal, diesmal nur vorübergehend. Die erste Datei bleibt daneben liegen.
fill("Link", link);
const keep = [...document.querySelectorAll("label")].find((e) => e.textContent === "Wie lange behalten?").control;
keep.value = "1 Stunde";
keep.dispatchEvent(new Event("change", { bubbles: true }));
await click("Laden");
await shows("Lageplan (2).txt");
await shows("Die App löscht sie am");
await click("Datei löschen");
await until("Rückfrage", () => document.querySelector("dialog[open]"));
document.querySelector("dialog[open] .danger").click();
await until("gelöschte Datei", () => !document.body.innerText.includes("Lageplan (2).txt"));

// Weder Link noch Einzelheiten zur Verbindung kommen zurück zur Oberfläche.
const received = JSON.stringify(await window.__TAURI__.core.invoke("received", { seen: 0 }));
check(`Link in ${received}`, !received.includes(link.split("/s/")[1]));
await click("Kurz teilen");
await shows("Gilt bis");
