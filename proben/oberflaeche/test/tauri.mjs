// Prüft eine Probe im Tauri-Fenster: anlegen, App beenden, neu starten, noch da.
// Braucht WebKitWebDriver (Linux) und eine Anzeige. Aufruf: node test/tauri.mjs leptos 4501
import { spawn } from "node:child_process";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { fileURLToPath } from "node:url";
import assert from "node:assert/strict";

const [name, port] = process.argv.slice(2);
const binary = fileURLToPath(new URL(`../tauri/target/probe-${name}`, import.meta.url));
const home = mkdtempSync(`${tmpdir()}/probe-${name}-`);
const driver = spawn("WebKitWebDriver", [`--port=${port}`], {
  env: { ...process.env, HOME: home, XDG_DATA_HOME: `${home}/data`, XDG_CACHE_HOME: `${home}/cache`, TAURI_AUTOMATION: "true", TAURI_WEBVIEW_AUTOMATION: "true" },
  stdio: "inherit",
});
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const call = async (method, path, body) => {
  const response = await fetch(`http://127.0.0.1:${port}${path}`, { method, body: body && JSON.stringify(body) });
  const { value } = await response.json();
  if (!response.ok) throw new Error(JSON.stringify(value));
  return value;
};
const start = async () => {
  const { sessionId } = await call("POST", "/session", {
    capabilities: { alwaysMatch: { "webkitgtk:browserOptions": { binary } } },
  });
  const run = (script) => call("POST", `/session/${sessionId}/execute/sync`, { script, args: [] });
  const until = async (script) => {
    for (let i = 0; i < 50; i++) {
      if (await run(script)) return;
      await wait(200);
    }
    throw new Error(`Nicht eingetreten: ${script}\n${await run("return document.documentElement.outerHTML")}`);
  };
  const type = async (css, text) => {
    const found = await call("POST", `/session/${sessionId}/element`, { using: "css selector", value: css });
    await call("POST", `/session/${sessionId}/element/${Object.values(found)[0]}/value`, { text });
  };
  return { run, until, type, session: `/session/${sessionId}` };
};

try {
  await wait(1000);
  let app = await start();
  await app.until("return !!document.querySelector('#title')");
  assert.equal(await app.run("return '__TAURI_INTERNALS__' in window"), true);
  await app.type("#title", "Sommerfest");
  await app.type("#location", "Halle 1");
  await app.run("document.querySelector('button').click()");
  await app.until("return document.querySelector('[role=status]').textContent.includes('gespeichert')");
  await wait(500);
  await call("DELETE", app.session);
  await wait(1500);

  app = await start();
  await app.until("return document.querySelectorAll('li').length === 1");
  assert.equal(await app.run("return document.querySelector('li').textContent"), "Sommerfest, Halle 1");
  const webgl = await app.run("return !!document.querySelector('canvas').getContext('webgl2')");
  const png = await call("GET", `${app.session}/screenshot`);
  writeFileSync(`${home}/image.png`, Buffer.from(png, "base64"));
  await call("DELETE", app.session);
  console.log(JSON.stringify({ name, ok: true, webgl, image: `${home}/image.png` }));
} finally {
  driver.kill();
}
