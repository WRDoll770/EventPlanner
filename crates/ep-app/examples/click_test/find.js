await shows("Winterklang");
await shows("Stadthalle");
const bar = await until("Balken", () => document.querySelector(".bar"));
check("Der Balken hat keine Breite", bar.style.width !== "" && bar.getBoundingClientRect().width > 0);

// Nichts außer Laden und Speichern ist erlaubt. Die Namen gibt es in Tauri wirklich.
for (const [command, args] of [
  ["plugin:path|resolve_directory", { directory: 1 }],
  ["plugin:window|set_title", { label: "main", value: "x" }],
  ["plugin:webview|create_webview_window", { options: { label: "zwei", url: "index.html" } }],
  ["plugin:event|emit", { event: "x", payload: null }],
  ["plugin:app|version", {}],
  // Dateien wählt nur die App selbst aus, und einen Ort nimmt sie nicht an.
  ["plugin:dialog|open", { options: { multiple: true } }],
  ["plugin:dialog|save", { options: {} }],
]) {
  let answer;
  try {
    await window.__TAURI__.core.invoke(command, args);
    answer = "erlaubt";
  } catch (error) {
    answer = String(error);
  }
  check(`${command}: ${answer}`, answer.includes("not allowed"));
}

// Kein Netz und keine fremden Skripte.
const blocked = [];
document.addEventListener("securitypolicyviolation", (event) => blocked.push(event.effectiveDirective));
await fetch("http://127.0.0.1:9/").then(() => check("Netz ist erlaubt", false), () => {});
const script = document.createElement("script");
script.textContent = "window.foreign = true;";
document.body.append(script);
await until("Sperre", () => blocked.length >= 2);
check(`gesperrt ist nur ${blocked}`, blocked[0] === "connect-src" && blocked[1].startsWith("script-src"));
check("Ein fremdes Skript lief", window.foreign === undefined);

// Auch ein Link führt nicht zu einer fremden Seite.
location.href = "http://127.0.0.1:9/";
await new Promise((resolve) => setTimeout(resolve, 1000));
check("Fremde Seite geöffnet", document.body.innerText.includes("Winterklang"));

// Modell und Startpunkt haben den Neustart überstanden.
await openModels();
await shows("halle.glb");
const keys = await storedModels(false, (models, finished) => finished(models.getAllKeys()));
check(`Startpunkt fehlt: ${keys}`, keys.some((key) => key.endsWith("/start")));
await visitModel();
location.hash = "#/";
await shows("Winterklang");
