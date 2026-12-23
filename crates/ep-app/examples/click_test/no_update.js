await shows("Winterklang");
await shows("Verbunden");
const { invoke } = window.__TAURI__.core;
// Der Server bietet etwas an, für die App ist es aber nicht neuer.
const answer = await invoke("request", { request: { method: "GET", path: "api/app-update", body: null } });
check(`Angebot ${answer.body}`, JSON.parse(answer.body).release === "0.1.0+20");
check("Update angeboten", (await invoke("find_update")) === null);
const problem = await invoke("install_update").then(() => "installiert", String);
check(problem, problem.includes("kein neueres Update"));
check("Hinweis", !document.body.innerText.includes("Neue Version"));
